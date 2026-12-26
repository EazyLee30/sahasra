//! Upload-only bindings for file inputs explicitly associated with a visible
//! control. An explicit Upload request is the only gesture. There is no
//! pending file selection, global chooser interception, or implicit retry.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use sahasra_core::{HandId, SahasraError, SahasraResult, SnapshotResponse};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    ChromiumCdpDriver, RawAxNode, STALE_ELEMENT_REF_CODE, SnapshotEngine, ax_document_id,
    validate_and_canonicalize_upload_files,
};

const FIND_FILES: &str = include_str!("hidden_upload.js");
const MAX_FILES: usize = 32;
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_SELECTION_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Debug, Deserialize, Serialize)]
struct Control {
    origin: String,
    name: String,
    label: String,
    accept: String,
    multiple: bool,
}

#[derive(Debug)]
pub(super) struct Binding {
    frame: String,
    document: i64,
    input: i64,
    trigger: i64,
    control: Control,
}

fn stale() -> SahasraError {
    SahasraError::TargetNotActionable(format!(
        "{STALE_ELEMENT_REF_CODE}: file control or its visible trigger changed. Take a new snapshot"
    ))
}

fn invalid(reason: &str) -> SahasraError {
    SahasraError::InvalidConfig(reason.to_owned())
}

fn object_id(remote: &Value) -> SahasraResult<&str> {
    remote["objectId"].as_str().ok_or_else(stale)
}

impl ChromiumCdpDriver {
    async fn upload_world(&self, frame: &str) -> SahasraResult<i64> {
        let world = self
            .client
            .call(
                "Page.createIsolatedWorld",
                json!({
                    "frameId":frame, "worldName":"sahasra.file-controls",
                }),
            )
            .await?;
        world["executionContextId"].as_i64().ok_or_else(stale)
    }

    async fn upload_object(&self, group: &str, world: i64, id: i64) -> SahasraResult<String> {
        let resolved = self
            .client
            .call(
                "DOM.resolveNode",
                json!({
                    "backendNodeId":id, "executionContextId":world, "objectGroup":group
                }),
            )
            .await?;
        object_id(&resolved["object"]).map(str::to_owned)
    }

    async fn find_hidden_uploads(
        &self,
        frame: &str,
        document: i64,
        group: &str,
    ) -> SahasraResult<Vec<Binding>> {
        let world = self.upload_world(frame).await?;
        let doc = self.upload_object(group, world, document).await?;
        let list = self
            .client
            .call(
                "Runtime.callFunctionOn",
                json!({
                    "objectId":doc,"functionDeclaration":FIND_FILES,"objectGroup":group,
                }),
            )
            .await?;
        if list["result"]["subtype"] != "array" || list.get("exceptionDetails").is_some() {
            return Err(stale());
        }
        let props = self
            .client
            .call(
                "Runtime.getProperties",
                json!({
                    "objectId":object_id(&list["result"])?,"ownProperties":true,
                }),
            )
            .await?;
        let indexed = props["result"]
            .as_array()
            .ok_or_else(stale)?
            .iter()
            .filter_map(|entry| {
                Some((
                    entry["name"].as_str()?.parse::<usize>().ok()?,
                    &entry["value"],
                ))
            })
            .collect::<BTreeMap<_, _>>();
        if indexed.len() > 3 * MAX_FILES || !indexed.len().is_multiple_of(3) {
            return Err(stale());
        }
        // Each triple contains two remote nodes and one metadata string. Resolve
        // every node in one pipeline, regardless of the number of controls.
        let mut calls = Vec::with_capacity(indexed.len() / 3 * 2);
        let mut controls = Vec::with_capacity(indexed.len() / 3);
        for i in (0..indexed.len()).step_by(3) {
            for pos in [i, i + 1] {
                let remote = indexed.get(&pos).ok_or_else(stale)?;
                calls.push((
                    "DOM.describeNode",
                    json!({
                        "objectId": object_id(remote)?, "depth": 0
                    }),
                ));
            }
            let meta = indexed.get(&(i + 2)).ok_or_else(stale)?;
            let control: Control = serde_json::from_str(meta["value"].as_str().ok_or_else(stale)?)
                .map_err(|_| stale())?;
            controls.push(control);
        }
        let nodes = self.client.call_pipelined(&calls).await?;
        let backend_id = |node: &Value| {
            node["node"]["backendNodeId"]
                .as_i64()
                .filter(|id| *id > 0)
                .ok_or_else(stale)
        };
        controls
            .into_iter()
            .zip(nodes.chunks_exact(2))
            .map(|(control, pair)| {
                Ok(Binding {
                    frame: frame.to_owned(),
                    document,
                    input: backend_id(&pair[0])?,
                    trigger: backend_id(&pair[1])?,
                    control,
                })
            })
            .collect()
    }

    async fn release_upload_group(&self, group: &str) {
        let _ = self
            .client
            .call("Runtime.releaseObjectGroup", json!({"objectGroup":group}))
            .await;
    }

    pub(super) async fn append_hidden_uploads(
        &self,
        ax: &Value,
        url: &str,
        nodes: &mut Vec<RawAxNode>,
    ) -> Vec<Binding> {
        let (Some(document), Some(frame)) =
            (ax_document_id(ax), ax["nodes"][0]["frameId"].as_str())
        else {
            return Vec::new();
        };
        let group = uuid::Uuid::new_v4().to_string();
        let result = self.find_hidden_uploads(frame, document, &group).await;
        self.release_upload_group(&group).await;
        // Discovery failures must not degrade unrelated visible AX operations.
        let Ok(mut bindings) = result else {
            return Vec::new();
        };
        bindings.retain(|bound| {
            url.strip_prefix(&bound.control.origin)
                .is_some_and(|tail| tail.starts_with('/'))
                && !nodes
                    .iter()
                    .any(|n| !n.hidden && !n.ignored && n.backend_dom_node_id == Some(bound.input))
        });
        for bound in &bindings {
            nodes.push(RawAxNode {
                role: "upload".into(),
                name: bound.control.name.clone(),
                backend_dom_node_id: Some(bound.input),
                ..RawAxNode::default()
            });
        }
        bindings
    }

    pub(super) async fn remember_hidden_uploads(
        &self,
        snapshots: &SnapshotEngine,
        response: &SnapshotResponse,
        bindings: Vec<Binding>,
    ) {
        let mut registry = self.hidden_uploads.lock().await;
        if registry.is_empty() && bindings.is_empty() {
            return;
        }
        registry.retain(|handle, bound| {
            snapshots.resolve_handle(handle, None).is_ok_and(|element| {
                element.node.role == "upload" && element.backend_dom_node_id == Some(bound.input)
            })
        });
        if bindings.is_empty() || super::guard::checking_observation() {
            return;
        }
        // Only issue a binding for an actually returned upload handle. An
        // unchanged diff, partial observation or another Hand must not rearm it.
        let mut by_id: BTreeMap<_, _> = bindings
            .into_iter()
            .map(|binding| (binding.input, binding))
            .collect();
        for node in response.nodes.iter().filter(|node| node.role == "upload") {
            if let Ok(resolved) =
                snapshots.resolve_handle_for_hand(&response.hand_id, &node.handle, None)
                && let Some(id) = resolved.backend_dom_node_id
                && let Some(binding) = by_id.remove(&id)
            {
                registry.insert(node.handle.clone(), binding);
            }
        }
    }

    pub(super) async fn upload_from_snapshot(
        &self,
        hand_id: &HandId,
        handle: &str,
        paths: &[String],
    ) -> SahasraResult<()> {
        let snapshots = self.snapshots.lock().await;
        let resolved = snapshots.resolve_handle_for_hand(hand_id, handle, None)?;
        if resolved.node.role != "upload" {
            drop(snapshots);
            let canonical = validate_and_canonicalize_upload_files(paths)?;
            return self
                .execute_upload_handle(hand_id, &resolved, &canonical)
                .await;
        }
        // Consume before awaiting CDP. Failed, cancelled and concurrent attempts
        // cannot inherit the previous request's file paths or target.
        let binding = self
            .hidden_uploads
            .lock()
            .await
            .remove(handle)
            .ok_or_else(stale)?;
        drop(snapshots);
        if Some(binding.input) != resolved.backend_dom_node_id
            || binding.control.name != resolved.node.name
        {
            return Err(stale());
        }
        let files = validate_selection(paths, &binding.control)?;
        let group = uuid::Uuid::new_v4().to_string();
        let result = self.upload_bound_files(&group, &binding, files).await;
        self.release_upload_group(&group).await;
        result
    }

    async fn upload_bound_files(
        &self,
        group: &str,
        binding: &Binding,
        files: Selection,
    ) -> SahasraResult<()> {
        let world = self
            .upload_world(&binding.frame)
            .await
            .map_err(|_| stale())?;
        let (doc, input, trigger) = tokio::try_join!(
            self.upload_object(group, world, binding.document),
            self.upload_object(group, world, binding.input),
            self.upload_object(group, world, binding.trigger),
        )
        .map_err(|_| stale())?;
        let check = self
            .client
            .call(
                "Runtime.callFunctionOn",
                json!({
                    "objectId":doc,"functionDeclaration":FIND_FILES,"objectGroup":group,
                    "arguments":[{"objectId":input},{"objectId":trigger},{"value":binding.control}],
                }),
            )
            .await?;
        if check["result"]["type"] != "function" || check.get("exceptionDetails").is_some() {
            return Err(stale());
        }
        let verifier = object_id(&check["result"])?;
        let sent = self
            .client
            .call(
                "DOM.setFileInputFiles",
                json!({
                    "objectId":input,"files":files.paths,
                }),
            )
            .await;
        // Close the event observer even if Chromium did not acknowledge dispatch.
        let observed = self
            .client
            .call(
                "Runtime.callFunctionOn",
                json!({
                    "objectId":verifier,"objectGroup":group,"returnByValue":true,
                    "functionDeclaration":"function(){return this()}"
                }),
            )
            .await;
        if sent.is_err()
            || !observed.is_ok_and(|reply| reply["result"]["value"] == json!(files.selected))
        {
            return Err(SahasraError::ProtocolError(
                "file selection cancelled or unconfirmed, verify page state before retrying".into(),
            ));
        }
        Ok(())
    }
}

struct Selection {
    paths: Vec<String>,
    selected: Vec<(String, u64)>,
}

fn validate_selection(paths: &[String], target: &Control) -> SahasraResult<Selection> {
    if paths.is_empty() || paths.len() > MAX_FILES || (paths.len() > 1 && !target.multiple) {
        return Err(invalid(
            "file count not allowed by upload control or 32-file limit",
        ));
    }
    let invalid_file = || invalid("upload requires an explicit readable regular local file");
    for path in paths {
        if !std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file()) {
            return Err(invalid_file());
        }
    }
    let paths = validate_and_canonicalize_upload_files(paths).map_err(|_| invalid_file())?;
    let mut selected = Vec::with_capacity(paths.len());
    let mut bytes = 0;
    let mut seen = HashSet::new();
    for path in &paths {
        let name = Path::new(path)
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty() && !s.contains(char::is_control))
            .ok_or_else(invalid_file)?;
        if !seen.insert(path) || !accepts(&target.accept, name) {
            return Err(invalid(
                "duplicate or unsupported file type for this upload control",
            ));
        }
        let meta = std::fs::File::open(path)
            .and_then(|file| file.metadata())
            .map_err(|_| invalid_file())?;
        if !meta.is_file() {
            return Err(invalid_file());
        }
        if meta.len() > MAX_FILE_BYTES || bytes + meta.len() > MAX_SELECTION_BYTES {
            return Err(invalid(
                "upload exceeds 4 MiB per file or 8 MiB per selection",
            ));
        }
        bytes += meta.len();
        selected.push((name.to_owned(), meta.len()));
    }
    Ok(Selection { paths, selected })
}

// HTML accept hints describe a file's extension/MIME, not content validation.
// Unrecognized MIME restrictions fail closed unless an explicit extension matches.
fn accepts(accept: &str, name: &str) -> bool {
    if accept.trim().is_empty() {
        return true;
    }
    let name = name.to_ascii_lowercase();
    let mime = match name.rsplit_once('.').map(|(_, ext)| ext) {
        Some("txt") => "text/plain",
        Some("csv") => "text/csv",
        Some("json") => "application/json",
        Some("pdf") => "application/pdf",
        Some("zip") => "application/zip",
        Some("jpeg" | "jpg") => "image/jpeg",
        Some("png") => "image/png",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("avif") => "image/avif",
        Some("svg") => "image/svg+xml",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        _ => "",
    };
    accept.split(',').any(|s| {
        let spec = s.trim().to_ascii_lowercase();
        (spec.starts_with('.') && spec.len() > 1 && name.ends_with(&spec))
            || !mime.is_empty()
                && (spec == mime
                    || matches!(spec.as_str(), "image/*" | "video/*" | "audio/*")
                        && mime.starts_with(spec.trim_end_matches('*')))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attachment_control(accept: &str) -> Control {
        Control {
            origin: "https://example.invalid".into(),
            name: "Document".into(),
            label: "Attach".into(),
            accept: accept.into(),
            multiple: false,
        }
    }

    #[test]
    fn hidden_upload_supported_accept_specs_and_unknown_types_fail_closed() {
        assert!(accepts("", "report.docx"));
        assert!(accepts(" .tar.gz, .pdf", "Review.TAR.GZ"));
        assert!(accepts("image/*", "holiday.JPG"));
        assert!(accepts("application/pdf, text/plain", "README.txt"));
        assert!(!accepts("image/*", "holiday.jpg.exe"));
        assert!(!accepts("image/*", "image"));
        assert!(!accepts("text/*", "notes.txt"));
        assert!(!accepts("unknown/mime", "report.txt"));
        assert!(!accepts(" , , ", "report.txt"));
    }

    #[test]
    fn hidden_upload_rejects_counts_size_duplicates_and_disallowed_types() -> std::io::Result<()> {
        struct Scratch(std::path::PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&dir)?;
        let scratch = Scratch(dir);
        let mut files = Vec::new();
        for name in ["first.txt", "second.txt", "third.txt"] {
            let path = scratch.0.join(name);
            std::fs::File::create(&path)?.set_len(MAX_FILE_BYTES)?;
            files.push(path.to_string_lossy().into_owned());
        }
        let mut control = attachment_control("text/plain");
        assert!(validate_selection(&[], &control).is_err());
        assert!(validate_selection(&files[..1], &control).is_ok());
        assert!(validate_selection(&files[..2], &control).is_err());
        assert!(validate_selection(&files[..1], &attachment_control(".zip")).is_err());
        control.multiple = true;
        assert!(validate_selection(&files[..2], &control).is_ok());
        assert!(validate_selection(&files, &control).is_err());
        assert!(validate_selection(&vec![files[0].clone(); MAX_FILES + 1], &control).is_err());
        assert!(validate_selection(&[files[0].clone(), files[0].clone()], &control).is_err());
        #[cfg(unix)]
        {
            let alias = scratch.0.join("alias.txt");
            std::os::unix::fs::symlink(&files[0], &alias)?;
            assert!(validate_selection(&[alias.to_string_lossy().into_owned()], &control).is_err());
        }
        std::fs::File::create(&files[0])?.set_len(MAX_FILE_BYTES + 1)?;
        assert!(validate_selection(&files[..1], &control).is_err());
        Ok(())
    }
}

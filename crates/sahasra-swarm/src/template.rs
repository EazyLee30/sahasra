//! Safe per-hand template variable substitution with automatic secret redaction.

use std::collections::{BTreeMap, HashSet};
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::{SwarmError, SwarmResult};

/// Placeholder emitted in redacted template output, logs, and debug representations.
pub const REDACTED_PLACEHOLDER: &str = "[REDACTED]";

/// A single substitution variable bound to a Hand's template rendering context.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateVariable {
    /// Raw substitution value.
    pub value: String,
    /// When `true`, the value is replaced by [`REDACTED_PLACEHOLDER`] in redacted output and `Debug`.
    pub secret: bool,
}

impl TemplateVariable {
    /// Creates a non-secret plain variable.
    pub fn plain(value: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            secret: false,
        }
    }

    /// Creates a secret variable whose value is always redacted in logs and debug output.
    pub fn secret(value: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            secret: true,
        }
    }
}

impl fmt::Debug for TemplateVariable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let displayed = if self.secret {
            REDACTED_PLACEHOLDER
        } else {
            self.value.as_str()
        };
        f.debug_struct("TemplateVariable")
            .field("value", &displayed)
            .field("secret", &self.secret)
            .finish()
    }
}

/// Per-hand variable bindings used during Multi-Cursor template rendering.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VariableContext {
    vars: BTreeMap<String, TemplateVariable>,
}

impl VariableContext {
    /// Creates an empty [`VariableContext`].
    pub const fn new() -> Self {
        Self {
            vars: BTreeMap::new(),
        }
    }

    /// Inserts a non-secret variable into this context.
    pub fn insert_plain(&mut self, key: impl Into<String>, value: impl Into<String>) -> &mut Self {
        self.vars.insert(key.into(), TemplateVariable::plain(value));
        self
    }

    /// Inserts a secret variable into this context.
    pub fn insert_secret(&mut self, key: impl Into<String>, value: impl Into<String>) -> &mut Self {
        self.vars
            .insert(key.into(), TemplateVariable::secret(value));
        self
    }

    /// Builder-style insertion of a non-secret variable.
    pub fn with_plain(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.insert_plain(key, value);
        self
    }

    /// Builder-style insertion of a secret variable.
    pub fn with_secret(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.insert_secret(key, value);
        self
    }

    /// Builder-style helper inserting `"email"` as a plain variable.
    pub fn with_email(self, email: impl Into<String>) -> Self {
        self.with_plain("email", email)
    }

    /// Builder-style helper inserting `"totp"` as a secret variable.
    pub fn with_totp(self, totp: impl Into<String>) -> Self {
        self.with_secret("totp", totp)
    }

    /// Looks up a variable binding by key.
    pub fn get(&self, key: &str) -> Option<&TemplateVariable> {
        self.vars.get(key)
    }

    /// Returns `true` if a variable binding exists for `key`.
    pub fn contains_key(&self, key: &str) -> bool {
        self.vars.contains_key(key)
    }

    /// Returns `true` if no variables are bound in this context.
    pub fn is_empty(&self) -> bool {
        self.vars.is_empty()
    }

    /// Returns the number of variables bound in this context.
    pub fn len(&self) -> usize {
        self.vars.len()
    }

    /// Collects all non-empty secret values sorted longest-first for leak-free redaction.
    fn secret_values_longest_first(&self) -> Vec<&str> {
        let mut secrets: Vec<&str> = self
            .vars
            .values()
            .filter(|var| var.secret && !var.value.is_empty())
            .map(|var| var.value.as_str())
            .collect();
        secrets.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        secrets.dedup();
        secrets
    }
}

/// Output of rendering a template against a [`VariableContext`].
///
/// Both [`fmt::Debug`] and [`fmt::Display`] strictly output only `redacted` and never reveal
/// `resolved` so logging or formatting cannot leak secret values.
#[derive(Clone, PartialEq, Eq)]
pub struct RenderedTemplate {
    /// Fully substituted string containing actual secret values (for action execution only).
    pub resolved: String,
    /// Safe display/audit string with all secret variables replaced by [`REDACTED_PLACEHOLDER`].
    pub redacted: String,
    /// Deduplicated list of substituted variable keys in order of first appearance.
    pub substituted_keys: Vec<String>,
    /// Deduplicated list of secret variable keys redacted during rendering.
    pub redacted_keys: Vec<String>,
}

impl RenderedTemplate {
    /// Returns the resolved string containing substituted values.
    pub fn resolved(&self) -> &str {
        &self.resolved
    }

    /// Returns the redacted string safe for logs, receipts, and audit events.
    pub fn redacted(&self) -> &str {
        &self.redacted
    }

    /// Returns `true` if at least one secret variable was substituted and redacted.
    pub fn has_secrets(&self) -> bool {
        !self.redacted_keys.is_empty()
    }
}

impl fmt::Display for RenderedTemplate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.redacted)
    }
}

impl fmt::Debug for RenderedTemplate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RenderedTemplate")
            .field("redacted", &self.redacted)
            .field("substituted_keys", &self.substituted_keys)
            .field("redacted_keys", &self.redacted_keys)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TemplateToken<'a> {
    Literal(&'a str),
    EscapedOpen,
    EscapedClose,
    Variable(&'a str),
}

/// Stateless template renderer supporting `{{var}}` placeholders, `\{\{`/`\}\}` escapes,
/// strict syntax validation, and automatic secret redaction.
#[derive(Debug, Clone, Default)]
pub struct TemplateRenderer;

impl TemplateRenderer {
    /// Creates a new [`TemplateRenderer`].
    pub const fn new() -> Self {
        Self
    }

    /// Extracts all referenced variable names in first-appearance order without duplicates.
    pub fn extract_variables(template: &str) -> SwarmResult<Vec<String>> {
        let tokens = parse_template(template)?;
        let mut seen = HashSet::new();
        let mut vars = Vec::new();
        for token in tokens {
            if let TemplateToken::Variable(name) = token
                && seen.insert(name)
            {
                vars.push(name.to_owned());
            }
        }
        Ok(vars)
    }

    /// Renders `template` against `ctx`, producing both resolved and redacted outputs.
    #[allow(clippy::unused_self)]
    pub fn render(&self, template: &str, ctx: &VariableContext) -> SwarmResult<RenderedTemplate> {
        let tokens = parse_template(template)?;

        for token in &tokens {
            if let TemplateToken::Variable(name) = *token
                && !ctx.contains_key(name)
            {
                let redacted_template = render_redacted_preview(&tokens, ctx);
                return Err(SwarmError::MissingTemplateVariable {
                    variable: name.to_owned(),
                    redacted_template,
                });
            }
        }

        let mut resolved = String::with_capacity(template.len());
        let mut redacted = String::with_capacity(template.len());
        let mut substituted_keys = Vec::new();
        let mut substituted_seen = HashSet::new();
        let mut redacted_keys = Vec::new();
        let mut redacted_seen = HashSet::new();

        for token in tokens {
            match token {
                TemplateToken::Literal(text) => {
                    resolved.push_str(text);
                    redacted.push_str(text);
                }
                TemplateToken::EscapedOpen => {
                    resolved.push_str("{{");
                    redacted.push_str("{{");
                }
                TemplateToken::EscapedClose => {
                    resolved.push_str("}}");
                    redacted.push_str("}}");
                }
                TemplateToken::Variable(name) => {
                    let Some(var) = ctx.get(name) else {
                        return Err(SwarmError::MissingTemplateVariable {
                            variable: name.to_owned(),
                            redacted_template: render_redacted_preview(
                                &parse_template(template)?,
                                ctx,
                            ),
                        });
                    };
                    resolved.push_str(&var.value);
                    if var.secret {
                        redacted.push_str(REDACTED_PLACEHOLDER);
                        if redacted_seen.insert(name) {
                            redacted_keys.push(name.to_owned());
                        }
                    } else {
                        redacted.push_str(&var.value);
                    }
                    if substituted_seen.insert(name) {
                        substituted_keys.push(name.to_owned());
                    }
                }
            }
        }

        Ok(RenderedTemplate {
            resolved,
            redacted,
            substituted_keys,
            redacted_keys,
        })
    }

    /// Replaces every non-empty secret variable value in `ctx` with [`REDACTED_PLACEHOLDER`],
    /// matching longest secrets first to prevent partial leaks.
    pub fn redact_text(text: &str, ctx: &VariableContext) -> String {
        let secrets = ctx.secret_values_longest_first();
        if secrets.is_empty() || text.is_empty() {
            return text.to_owned();
        }

        let mut out = String::with_capacity(text.len());
        let mut idx = 0usize;
        while let Some(rest) = text.get(idx..) {
            if rest.is_empty() {
                break;
            }
            if let Some(matched) = secrets
                .iter()
                .copied()
                .find(|secret| rest.starts_with(*secret))
            {
                out.push_str(REDACTED_PLACEHOLDER);
                idx += matched.len();
            } else if let Some(ch) = rest.chars().next() {
                out.push(ch);
                idx += ch.len_utf8();
            } else {
                break;
            }
        }
        out
    }
}

fn is_valid_variable_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn push_literal<'a>(
    tokens: &mut Vec<TemplateToken<'a>>,
    template: &'a str,
    start: usize,
    end: usize,
) {
    if start < end
        && let Some(slice) = template.get(start..end)
    {
        tokens.push(TemplateToken::Literal(slice));
    }
}

fn parse_template(template: &str) -> SwarmResult<Vec<TemplateToken<'_>>> {
    let bytes = template.as_bytes();
    let len = bytes.len();
    let mut tokens = Vec::new();
    let mut i = 0usize;
    let mut lit_start = 0usize;

    while i < len {
        if bytes.get(i..i + 4) == Some(b"\\{\\{") {
            push_literal(&mut tokens, template, lit_start, i);
            tokens.push(TemplateToken::EscapedOpen);
            i += 4;
            lit_start = i;
            continue;
        }
        if bytes.get(i..i + 4) == Some(b"\\}\\}") {
            push_literal(&mut tokens, template, lit_start, i);
            tokens.push(TemplateToken::EscapedClose);
            i += 4;
            lit_start = i;
            continue;
        }
        if bytes.get(i..i + 2) == Some(b"{{") {
            push_literal(&mut tokens, template, lit_start, i);
            let content_start = i + 2;
            let close_pos = find_closing_delimiter(bytes, content_start)?;
            let raw_name = template.get(content_start..close_pos).ok_or_else(|| {
                SwarmError::InvalidTemplateSyntax("invalid UTF-8 boundary in template".to_owned())
            })?;
            let var_name = raw_name.trim();
            if var_name.is_empty() {
                return Err(SwarmError::InvalidTemplateSyntax(
                    "empty template variable `{{}}`".to_owned(),
                ));
            }
            if !is_valid_variable_name(var_name) {
                return Err(SwarmError::InvalidTemplateSyntax(format!(
                    "invalid template variable name `{var_name}`"
                )));
            }
            tokens.push(TemplateToken::Variable(var_name));
            i = close_pos + 2;
            lit_start = i;
            continue;
        }
        if bytes.get(i..i + 2) == Some(b"}}") {
            return Err(SwarmError::InvalidTemplateSyntax(
                "unexpected stray `}}` delimiter in template".to_owned(),
            ));
        }
        i += 1;
    }

    push_literal(&mut tokens, template, lit_start, len);
    Ok(tokens)
}

fn find_closing_delimiter(bytes: &[u8], start: usize) -> SwarmResult<usize> {
    let mut j = start;
    while j < bytes.len() {
        if bytes.get(j..j + 2) == Some(b"{{") {
            return Err(SwarmError::InvalidTemplateSyntax(
                "nested or unclosed `{{` delimiter in template".to_owned(),
            ));
        }
        if bytes.get(j..j + 2) == Some(b"}}") {
            return Ok(j);
        }
        j += 1;
    }
    Err(SwarmError::InvalidTemplateSyntax(
        "unclosed `{{` delimiter in template".to_owned(),
    ))
}

fn render_redacted_preview(tokens: &[TemplateToken<'_>], ctx: &VariableContext) -> String {
    let mut preview = String::new();
    for token in tokens {
        match *token {
            TemplateToken::Literal(text) => preview.push_str(text),
            TemplateToken::EscapedOpen => preview.push_str("{{"),
            TemplateToken::EscapedClose => preview.push_str("}}"),
            TemplateToken::Variable(name) => match ctx.get(name) {
                Some(var) if var.secret => preview.push_str(REDACTED_PLACEHOLDER),
                Some(var) => preview.push_str(&var.value),
                None => {
                    preview.push_str("{{");
                    preview.push_str(name);
                    preview.push_str("}}");
                }
            },
        }
    }
    preview
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variable_debug_and_context_redaction() {
        let plain = TemplateVariable::plain("alice@example.com");
        let secret = TemplateVariable::secret("918273");
        assert!(format!("{plain:?}").contains("alice@example.com"));
        assert!(format!("{secret:?}").contains(REDACTED_PLACEHOLDER));
        assert!(!format!("{secret:?}").contains("918273"));

        let ctx = VariableContext::new()
            .with_email("alice@example.com")
            .with_totp("918273")
            .with_plain("tenant", "acme")
            .with_secret("api_key", "sk_live_secret");
        assert_eq!(ctx.len(), 4);
        assert!(!ctx.is_empty());
        assert!(ctx.contains_key("email"));
        assert!(ctx.contains_key("totp"));

        let ctx_dbg = format!("{ctx:?}");
        assert!(ctx_dbg.contains("alice@example.com"));
        assert!(ctx_dbg.contains(REDACTED_PLACEHOLDER));
        assert!(!ctx_dbg.contains("918273"));
        assert!(!ctx_dbg.contains("sk_live_secret"));
    }

    #[test]
    fn render_substitutes_and_redacts_secrets_and_escapes() -> SwarmResult<()> {
        let renderer = TemplateRenderer::new();
        let ctx = VariableContext::new()
            .with_email("bob@example.com")
            .with_totp("445566")
            .with_plain("enclave.region", "us-east_1");

        let tpl = "user={{ email }} otp={{totp}} reg={{enclave.region}} dup={{email}} lit=\\{\\{raw\\}\\}";
        let vars = TemplateRenderer::extract_variables(tpl)?;
        assert_eq!(vars, ["email", "totp", "enclave.region"]);

        let output = renderer.render(tpl, &ctx)?;
        assert_eq!(
            output.resolved(),
            "user=bob@example.com otp=445566 reg=us-east_1 dup=bob@example.com lit={{raw}}"
        );
        assert_eq!(
            output.redacted(),
            "user=bob@example.com otp=[REDACTED] reg=us-east_1 dup=bob@example.com lit={{raw}}"
        );
        assert!(output.has_secrets());
        assert_eq!(output.substituted_keys, ["email", "totp", "enclave.region"]);
        assert_eq!(output.redacted_keys, ["totp"]);

        let displayed = format!("{output}");
        assert_eq!(displayed, output.redacted());
        assert!(!displayed.contains("445566"));

        let debugged = format!("{output:?}");
        assert!(debugged.contains(REDACTED_PLACEHOLDER));
        assert!(!debugged.contains("445566"));
        Ok(())
    }

    #[test]
    fn missing_variable_error_never_leaks_secrets() {
        let renderer = TemplateRenderer::new();
        let ctx = VariableContext::new()
            .with_email("carol@example.com")
            .with_totp("778899");

        let result = renderer.render("{{email}} {{totp}} {{missing_pin}}", &ctx);
        let Err(SwarmError::MissingTemplateVariable {
            variable,
            redacted_template,
        }) = result
        else {
            panic!("expected MissingTemplateVariable error");
        };
        assert_eq!(variable, "missing_pin");
        assert!(redacted_template.contains(REDACTED_PLACEHOLDER));
        assert!(redacted_template.contains("{{missing_pin}}"));
        assert!(!redacted_template.contains("778899"));
    }

    #[test]
    fn rejects_invalid_template_syntax() {
        let renderer = TemplateRenderer::new();
        let ctx = VariableContext::new();
        let invalid_cases = [
            "unclosed {{email",
            "stray email}}",
            "empty {{}}",
            "whitespace only {{   }}",
            "invalid char {{bad$name}}",
            "nested {{a {{b}}}}",
        ];

        for case in invalid_cases {
            assert!(
                matches!(
                    TemplateRenderer::extract_variables(case),
                    Err(SwarmError::InvalidTemplateSyntax(_))
                ),
                "expected InvalidTemplateSyntax for extract_variables({case:?})"
            );
            assert!(
                matches!(
                    renderer.render(case, &ctx),
                    Err(SwarmError::InvalidTemplateSyntax(_))
                ),
                "expected InvalidTemplateSyntax for render({case:?})"
            );
        }
    }

    #[test]
    fn redact_text_replaces_longest_secrets_first_without_partial_leaks() {
        let mut ctx = VariableContext::new();
        ctx.insert_plain("email", "ops@example.com")
            .insert_secret("short", "tok")
            .insert_secret("long", "tok_super_secret")
            .insert_secret("empty", "")
            .insert_secret("placeholder_part", "ED");

        let text = "ops@example.com sent tok_super_secret and tok";
        let redacted = TemplateRenderer::redact_text(text, &ctx);
        assert_eq!(redacted, "ops@example.com sent [REDACTED] and [REDACTED]");
        assert!(!redacted.contains("tok"));
    }
}

use super::{
    Arc, CdpClient, ChromiumCdpDriver, FormActionTarget, HandId, MouseButton, PointerInputEvent,
    SahasraError, SahasraResult, json, pointer_event_to_cdp_params,
};

const DRAG_MOVE_STEPS: u32 = 6;

impl ChromiumCdpDriver {
    pub(super) async fn execute_drag_handle(
        &self,
        hand_id: &HandId,
        handle: &str,
        target_handle: &str,
    ) -> SahasraResult<()> {
        if !self.capabilities.supports_input_dispatch || !self.capabilities.supports_js {
            return Err(SahasraError::ProtocolError(format!(
                "drag is not supported by engine `{}`",
                self.capabilities.engine
            )));
        }

        let source = self.form_action_target(hand_id, handle).await?;
        let result = async {
            let target = self.form_action_target(hand_id, target_handle).await?;
            let result = self
                .drag_between(handle, &source, target_handle, &target)
                .await;
            self.release_action_target(&target).await;
            result
        }
        .await;
        self.release_action_target(&source).await;
        result.map_err(|error| match error {
            SahasraError::ProtocolError(reason) => SahasraError::ProtocolError(format!(
                "drag from `{handle}` to `{target_handle}` failed: {reason}"
            )),
            other => other,
        })
    }

    async fn drag_between(
        &self,
        handle: &str,
        source: &FormActionTarget,
        target_handle: &str,
        target: &FormActionTarget,
    ) -> SahasraResult<()> {
        {
            let frames = self.iframe_backend_frames.lock().await;
            let source_frame = frames.get(&source.backend_id).map(|frame| &frame.frame_id);
            let target_frame = frames.get(&target.backend_id).map(|frame| &frame.frame_id);
            if source_frame != target_frame {
                return Err(SahasraError::ProtocolError(
                    "cross-frame drag is not supported".to_owned(),
                ));
            }
        }

        self.get_box_model_center_for_backend_id(handle, source.backend_id, true)
            .await?;
        let end = self
            .get_box_model_center_for_backend_id(target_handle, target.backend_id, true)
            .await?;
        // Scrolling the destination can move the source as well.
        let start = self
            .get_box_model_center_for_backend_id(handle, source.backend_id, false)
            .await?;
        if (start.0 - end.0).hypot(start.1 - end.1) < 1.0 {
            return Err(SahasraError::ProtocolError(
                "source and destination centers are less than one pixel apart".to_owned(),
            ));
        }
        self.check_pointer_path(target, end).await?;
        self.move_to_action_target(source, start).await?;
        self.check_pointer_path(target, end).await?;

        let mut press = DragPress {
            client: Arc::clone(&self.client),
            last_point: Some(start),
        };
        let result = self
            .drag_with_button_held(target, start, end, &mut press)
            .await;
        if result.is_err() {
            recover_drag(&press.client, press.last_point.unwrap_or(start)).await;
        }
        press.last_point = None;
        result
    }

    async fn drag_with_button_held(
        &self,
        target: &FormActionTarget,
        start: (f64, f64),
        end: (f64, f64),
        press: &mut DragPress,
    ) -> SahasraResult<()> {
        dispatch_drag_pointer(
            &self.client,
            PointerInputEvent::down(start.0, start.1, MouseButton::Left),
            true,
        )
        .await?;
        for step in 1..DRAG_MOVE_STEPS {
            let progress = f64::from(step) / f64::from(DRAG_MOVE_STEPS);
            let point = (
                start.0 + (end.0 - start.0) * progress,
                start.1 + (end.1 - start.1) * progress,
            );
            press.move_to(point).await?;
        }
        // Chromium can send dragenter on the first move into the target and
        // dragover on the next. Pages commonly accept drops in dragover.
        for _ in 0..2 {
            self.check_pointer_path(target, end).await?;
            press.move_to(end).await?;
        }
        // A pointer or drag handler can cover or detach the drop target.
        self.check_pointer_path(target, end).await?;
        dispatch_drag_pointer(
            &self.client,
            PointerInputEvent::up(end.0, end.1, MouseButton::Left),
            false,
        )
        .await
    }
}

struct DragPress {
    client: Arc<CdpClient>,
    last_point: Option<(f64, f64)>,
}

impl DragPress {
    async fn move_to(&mut self, point: (f64, f64)) -> SahasraResult<()> {
        // A request can fail after Chromium has already received it.
        self.last_point = Some(point);
        let event = PointerInputEvent {
            button: MouseButton::Left,
            ..PointerInputEvent::move_to(point.0, point.1)
        };
        dispatch_drag_pointer(&self.client, event, true).await
    }
}

impl Drop for DragPress {
    fn drop(&mut self) {
        // The caller can abandon the action while a CDP request is in flight.
        if let Some(point) = self.last_point
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let client = Arc::clone(&self.client);
            runtime.spawn(async move { recover_drag(&client, point).await });
        }
    }
}

async fn dispatch_drag_pointer(
    client: &CdpClient,
    event: PointerInputEvent,
    held: bool,
) -> SahasraResult<()> {
    let mut params = pointer_event_to_cdp_params(&event);
    params["buttons"] = json!(u8::from(held));
    client.call("Input.dispatchMouseEvent", params).await?;
    Ok(())
}

async fn recover_drag(client: &CdpClient, point: (f64, f64)) {
    // Finish Chromium's native drag without dropping on an unchecked element.
    let _ = client.call("Input.cancelDragging", json!({})).await;
    let event = PointerInputEvent {
        click_count: 0,
        ..PointerInputEvent::up(point.0, point.1, MouseButton::Left)
    };
    let _ = dispatch_drag_pointer(client, event, false).await;
}

use sahasra_proto::NetworkBodyAccess;

use super::{
    BoxFuture, HandId, LiveChromiumBackend, NetworkDetailQuery, NetworkDetailResponse,
    PolicyAction, RbacPermission, RequestAuthContext, SahasraError, SahasraResult,
    require_inspectable_state,
};

struct BodyAccess<'a> {
    backend: &'a LiveChromiumBackend,
    auth: &'a RequestAuthContext,
    enclave: &'a str,
    hand_id: &'a HandId,
}

impl NetworkBodyAccess for BodyAccess<'_> {
    fn authorize<'a>(
        &'a self,
        request_url: &'a str,
        response_url: &'a str,
    ) -> BoxFuture<'a, SahasraResult<()>> {
        Box::pin(async move {
            for url in [request_url, response_url] {
                let action = PolicyAction::ExecuteAction {
                    action_name: "network_response_body".to_owned(),
                    url: Some(url.to_owned()),
                };
                self.backend
                    .check_enclave_access(self.auth, self.enclave, Some(&action))
                    .await
                    .map_err(|_| {
                        SahasraError::PolicyDenied(
                            "enclave policy denied reading the response body".to_owned(),
                        )
                    })?;
                self.backend
                    .enforce_network_url(
                        self.enclave,
                        url,
                        Some(self.hand_id.clone()),
                        &self.auth.auth.principal,
                    )
                    .await?;
                if request_url == response_url {
                    break;
                }
            }
            Ok(())
        })
    }
}

impl LiveChromiumBackend {
    pub(super) async fn network_detail_inner(
        &self,
        hand_id: HandId,
        query: NetworkDetailQuery,
    ) -> SahasraResult<NetworkDetailResponse> {
        query.validate()?;
        let auth = self.resolve_request_auth().await?;
        let entry = self.get_hand_entry(&hand_id).await?;
        let enclave = entry.meta.read().await.summary.enclave.clone();
        self.check_enclave_access(&auth, &enclave, None).await?;
        if query.include_body && !auth.auth.highest_role().grants(RbacPermission::ManageHands) {
            return Err(SahasraError::PolicyDenied(
                "reading a network response body requires ManageHands permission".to_owned(),
            ));
        }

        let _guard = entry.op_lock.lock().await;
        require_inspectable_state(entry.meta.read().await.summary.state)?;
        let driver = entry.current_driver().await?;
        let access = BodyAccess {
            backend: self,
            auth: &auth,
            enclave: &enclave,
            hand_id: &entry.hand_id,
        };
        tokio::select! {
            biased;
            () = entry.cancel.cancelled() => {
                Err(SahasraError::HandNotFound(entry.hand_id.to_string()))
            }
            result = driver.as_browser_driver().network_detail(&entry.hand_id, &query, &access) => result,
        }
    }
}

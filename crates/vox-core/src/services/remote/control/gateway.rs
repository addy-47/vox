use std::sync::Arc;

use crate::{
    commands,
    core::state::AppState,
    services::remote::{
        control::{classify_command, CommandClass},
        protocol::{
            errors::RemoteErrorCode,
            messages::{ControlMessage, ErrResponse, Req, Res},
        },
        security::redact_settings_value,
        session::CommandGateway as RemoteCommandGatewayTrait,
    },
};

/// Core remote command gateway (D8): holds only `Arc<AppState>`, enforces
/// the routing/redaction policy, then delegates to
/// `commands::CommandGateway::dispatch`. Replaces the shell
/// `adapters/remote_gateway.rs` (M2 closed: no handle-based re-resolution).
pub struct RemoteCommandGateway {
    state: Arc<AppState>,
}

impl RemoteCommandGateway {
    pub fn new(state: Arc<AppState>) -> Self {
        Self { state }
    }
}

#[async_trait::async_trait]
impl RemoteCommandGatewayTrait for RemoteCommandGateway {
    async fn dispatch(&self, req: Req) -> ControlMessage {
        let domain = req.args.get("domain").and_then(|v| v.as_str());
        let key = req.args.get("key").and_then(|v| v.as_str());

        if req.command == "apply_settings_patch" {
            if let Some(patch) = req.args.get("patch").and_then(|v| v.as_object()) {
                let any_denied = patch.iter().any(|(d, v)| {
                    v.as_object().is_some_and(|keys| {
                        keys.keys().any(|k| {
                            classify_command("update_setting", Some(d), Some(k))
                                == CommandClass::Denied
                        })
                    })
                });
                if any_denied {
                    return ControlMessage::Err(ErrResponse {
                        request_id: req.request_id,
                        code: RemoteErrorCode::Denied,
                        message: "One or more settings in patch are not permitted remotely".into(),
                    });
                }
            }
        } else if matches!(
            classify_command(&req.command, domain, key),
            CommandClass::Local | CommandClass::Denied
        ) {
            return ControlMessage::Err(ErrResponse {
                request_id: req.request_id,
                code: RemoteErrorCode::Denied,
                message: format!("Command '{}' is not permitted remotely", req.command),
            });
        }

        match commands::CommandGateway::dispatch(&self.state, &req.command, &req.args).await {
            Ok(mut val) => {
                if req.command == "get_settings" {
                    if let Some(settings) = val.get_mut("settings") {
                        redact_settings_value(settings);
                    }
                }
                ControlMessage::Res(Res {
                    request_id: req.request_id,
                    ok: true,
                    payload: val,
                })
            }
            Err(e) => ControlMessage::Err(ErrResponse {
                request_id: req.request_id,
                code: RemoteErrorCode::Denied,
                message: e.to_string(),
            }),
        }
    }
}

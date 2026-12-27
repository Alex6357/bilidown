use crate::server::api::ApiError;
use crate::server::config::UserConfig;
use crate::server::services;
use crate::server::state::ServiceRegister;
use axum::Json;
use axum::extract::{Path, State};
use bilidown_core::credential::{Credential, save_login_info};
use bilidown_core::error::Kind;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

#[derive(Debug, Clone, Serialize)]
pub struct QrState {
    pub session_id: String,
    pub status: String,
    pub message: Option<String>,
    pub credential_file: Option<String>,
    pub url: String,
    pub qr_svg: String,
}

#[derive(Clone)]
struct SmsSession {
    phone: u64,
    country: u32,
    recaptcha_token: Option<String>,
    payload: Option<Value>,
}

#[derive(Default)]
pub struct LoginManager {
    qr: Mutex<HashMap<String, QrState>>,
    sms: Mutex<HashMap<String, SmsSession>>,
}

impl LoginManager {
    fn insert_qr(&self, state: QrState) -> String {
        let id = state.session_id.clone();
        self.qr.lock().unwrap().insert(id.clone(), state);
        id
    }

    fn update_qr(
        &self,
        id: &str,
        status: &str,
        message: Option<String>,
        credential_file: Option<String>,
    ) {
        if let Some(state) = self.qr.lock().unwrap().get_mut(id) {
            state.status = status.to_string();
            state.message = message;
            state.credential_file = credential_file;
        }
    }

    fn insert_sms(&self, id: String, session: SmsSession) -> String {
        self.sms.lock().unwrap().insert(id.clone(), session);
        id
    }

    fn sms_session(&self, id: &str) -> Option<SmsSession> {
        self.sms.lock().unwrap().get(id).cloned()
    }

    fn update_sms_payload(&self, id: &str, payload: Option<Value>, token: Option<String>) {
        if let Some(session) = self.sms.lock().unwrap().get_mut(id) {
            if let Some(payload) = payload {
                session.payload = Some(payload);
            }
            if let Some(token) = token {
                session.recaptcha_token = Some(token);
            }
        }
    }

    fn remove_sms(&self, id: &str) {
        self.sms.lock().unwrap().remove(id);
    }
}

fn proxy(state: &ServiceRegister) -> Option<String> {
    state
        .config
        .read()
        .unwrap()
        .effective_proxy()
        .map(str::to_owned)
}

fn cookie_file_path(state: &ServiceRegister) -> PathBuf {
    let config = state.config.read().unwrap();
    config
        .user
        .as_ref()
        .and_then(|user| user.bili_cookie_file.clone())
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from("cookies.json"))
}

async fn finalize_login(
    state: &ServiceRegister,
    info: bilidown_core::credential::LoginInfo,
) -> Result<PathBuf, String> {
    let path = cookie_file_path(state);
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|error| format!("创建凭据目录失败: {error}"))?;
    }
    save_login_info(&path, &info)
        .await
        .map_err(|error| format!("保存凭据失败: {error}"))?;
    let mut config = state.config.read().unwrap().clone();
    let user = config.user.get_or_insert_with(UserConfig::default);
    user.bili_cookie = None;
    user.bili_cookie_file = Some(path.clone());
    services::apply_config(state, config).await?;
    Ok(path)
}

fn new_session_id() -> String {
    format!("{:016x}", rand::random::<u64>())
}

fn recaptcha_token(url: &str) -> Option<String> {
    url::Url::parse(url)
        .ok()?
        .query_pairs()
        .find_map(|(key, value)| {
            (key == "recaptcha_token" && !value.is_empty()).then(|| value.into_owned())
        })
}

pub async fn login_status(State(state): State<ServiceRegister>) -> Json<Value> {
    let path = cookie_file_path(&state);
    let configured = tokio::fs::read_to_string(&path)
        .await
        .ok()
        .and_then(|text| bilidown_core::bilibili_api::wbi::parse_cookie_header_from_json(&text))
        .is_some();
    Json(json!({
        "cookie_file": path.display().to_string(),
        "configured": configured,
    }))
}

pub async fn start_qr_login(
    State(state): State<ServiceRegister>,
) -> Result<Json<QrState>, ApiError> {
    let proxy = proxy(&state);
    let credential = Credential::new(proxy.as_deref());
    let value = tokio::time::timeout(Duration::from_secs(30), credential.get_qrcode())
        .await
        .map_err(|_| ApiError::bad_gateway("获取 B 站登录二维码超时"))?
        .map_err(|error| ApiError::bad_gateway(format!("获取 B 站登录二维码失败: {error}")))?;
    let raw_url = value["data"]["url"]
        .as_str()
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .ok_or_else(|| ApiError::bad_gateway("B 站返回的二维码链接为空"))?
        .to_string();
    let qr_url = raw_url
        .strip_prefix("https://")
        .map(|rest| format!("http://{rest}"))
        .unwrap_or_else(|| raw_url.clone());
    let code = qrcode::QrCode::new(qr_url)
        .map_err(|error| ApiError::bad_gateway(format!("生成二维码失败: {error}")))?;
    let qr_svg = code
        .render::<qrcode::render::svg::Color>()
        .min_dimensions(280, 280)
        .build();

    let session_id = new_session_id();
    let initial = QrState {
        session_id: session_id.clone(),
        status: "pending".to_string(),
        message: Some("等待扫码并确认".to_string()),
        credential_file: None,
        url: raw_url,
        qr_svg,
    };
    state.login.insert_qr(initial.clone());

    let task_state = state.clone();
    let task_session = session_id.clone();
    let task_credential = Credential::new(proxy.as_deref());
    tokio::spawn(async move {
        match task_credential.login_by_qrcode(value).await {
            Ok(info) => match finalize_login(&task_state, info).await {
                Ok(path) => {
                    task_state.login.update_qr(
                        &task_session,
                        "success",
                        Some("登录成功，凭据已保存".to_string()),
                        Some(path.display().to_string()),
                    );
                }
                Err(error) => {
                    task_state
                        .login
                        .update_qr(&task_session, "error", Some(error), None);
                }
            },
            Err(error) => {
                task_state.login.update_qr(
                    &task_session,
                    "error",
                    Some(format!("登录失败: {error}")),
                    None,
                );
            }
        }
    });
    Ok(Json(initial))
}

pub async fn qr_login_status(
    State(state): State<ServiceRegister>,
    Path(id): Path<String>,
) -> Result<Json<QrState>, ApiError> {
    let state_entry = state
        .login
        .qr
        .lock()
        .unwrap()
        .get(&id)
        .cloned()
        .ok_or_else(|| ApiError::not_found("login session not found"))?;
    Ok(Json(state_entry))
}

#[derive(Debug, Deserialize)]
pub struct PasswordRequest {
    username: String,
    password: String,
}

pub async fn password_login(
    State(state): State<ServiceRegister>,
    Json(request): Json<PasswordRequest>,
) -> Result<Json<Value>, ApiError> {
    let username = request.username.trim();
    if username.is_empty() || request.password.is_empty() {
        return Err(ApiError::bad_request("账号和密码不能为空"));
    }
    let proxy = proxy(&state);
    let credential = Credential::new(proxy.as_deref());
    let info = tokio::time::timeout(
        Duration::from_secs(60),
        credential.login_by_password(username, &request.password),
    )
    .await
    .map_err(|_| ApiError::bad_gateway("账号密码登录请求超时"))?
    .map_err(|error| ApiError::bad_gateway(format!("账号密码登录失败: {error}")))?;
    let path = finalize_login(&state, info)
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(json!({
        "ok": true,
        "credential_file": path.display().to_string(),
    })))
}

#[derive(Debug, Deserialize)]
pub struct WebCookiesRequest {
    #[serde(default)]
    sessdata: String,
    #[serde(default)]
    bili_jct: Option<String>,
    #[serde(default)]
    dede_user_id: Option<String>,
}

pub async fn web_cookies_login(
    State(state): State<ServiceRegister>,
    Json(request): Json<WebCookiesRequest>,
) -> Result<Json<Value>, ApiError> {
    let sessdata = request.sessdata.trim();
    if sessdata.is_empty() {
        return Err(ApiError::bad_request("SESSDATA 不能为空"));
    }
    let bili_jct = request
        .bili_jct
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let dede_user_id = request
        .dede_user_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let proxy = proxy(&state);
    let credential = Credential::new(proxy.as_deref());
    let login = async {
        if let Some(bili_jct) = bili_jct {
            credential.login_by_web_cookies(sessdata, bili_jct).await
        } else if let Some(dede_user_id) = dede_user_id {
            credential.login_by_web_qrcode(sessdata, dede_user_id).await
        } else {
            Err(Kind::from("需要提供 bili_jct 或 DedeUserID"))
        }
    };
    let info = tokio::time::timeout(Duration::from_secs(90), login)
        .await
        .map_err(|_| ApiError::bad_gateway("网页 Cookie 登录请求超时"))?
        .map_err(|error| ApiError::bad_gateway(format!("网页 Cookie 登录失败: {error}")))?;
    let path = finalize_login(&state, info)
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(json!({
        "ok": true,
        "credential_file": path.display().to_string(),
    })))
}

#[derive(Debug, Deserialize)]
pub struct SmsStartRequest {
    phone: u64,
    #[serde(default)]
    country_code: Option<u32>,
}

#[derive(Debug, Serialize)]
pub struct SmsStepResponse {
    session_id: String,
    status: String,
    recaptcha_url: Option<String>,
    message: Option<String>,
}

pub async fn sms_start(
    State(state): State<ServiceRegister>,
    Json(request): Json<SmsStartRequest>,
) -> Result<Json<SmsStepResponse>, ApiError> {
    if request.phone == 0 {
        return Err(ApiError::bad_request("手机号不能为空"));
    }
    let country = request.country_code.unwrap_or(86);
    let proxy = proxy(&state);
    let credential = Credential::new(proxy.as_deref());
    let send_result = tokio::time::timeout(
        Duration::from_secs(30),
        credential.send_sms(request.phone, country),
    )
    .await
    .map_err(|_| ApiError::bad_gateway("发送短信验证码超时"))?;
    let session_id = new_session_id();
    match send_result {
        Ok(payload) => {
            state.login.insert_sms(
                session_id.clone(),
                SmsSession {
                    phone: request.phone,
                    country,
                    recaptcha_token: None,
                    payload: Some(payload),
                },
            );
            Ok(Json(SmsStepResponse {
                session_id,
                status: "sms_sent".to_string(),
                recaptcha_url: None,
                message: Some("验证码已发送".to_string()),
            }))
        }
        Err(Kind::NeedRecaptcha(url)) => {
            let token = recaptcha_token(&url).ok_or_else(|| {
                ApiError::bad_gateway("无法解析滑块验证参数，请改用 CLI 短信登录")
            })?;
            state.login.insert_sms(
                session_id.clone(),
                SmsSession {
                    phone: request.phone,
                    country,
                    recaptcha_token: Some(token),
                    payload: None,
                },
            );
            Ok(Json(SmsStepResponse {
                session_id,
                status: "need_recaptcha".to_string(),
                recaptcha_url: Some(url),
                message: Some("需要完成滑块验证".to_string()),
            }))
        }
        Err(error) => Err(ApiError::bad_gateway(format!(
            "发送短信验证码失败: {error}"
        ))),
    }
}

#[derive(Debug, Deserialize)]
pub struct SmsRecaptchaRequest {
    challenge: String,
    validate: String,
}

pub async fn sms_recaptcha(
    State(state): State<ServiceRegister>,
    Path(id): Path<String>,
    Json(request): Json<SmsRecaptchaRequest>,
) -> Result<Json<SmsStepResponse>, ApiError> {
    let session = state
        .login
        .sms_session(&id)
        .ok_or_else(|| ApiError::not_found("SMS login session not found"))?;
    let challenge = request.challenge.trim();
    let validate = request.validate.trim();
    if challenge.is_empty() || validate.is_empty() {
        return Err(ApiError::bad_request("challenge 和 validate 不能为空"));
    }
    let token = session
        .recaptcha_token
        .ok_or_else(|| ApiError::bad_request("当前会话不需要滑块验证或验证参数已失效"))?;
    let proxy = proxy(&state);
    let credential = Credential::new(proxy.as_deref());
    let send_result = tokio::time::timeout(
        Duration::from_secs(30),
        credential.send_sms_with_recaptcha(
            session.phone,
            session.country,
            Some(challenge),
            Some(validate),
            Some(&token),
        ),
    )
    .await
    .map_err(|_| ApiError::bad_gateway("校验滑块验证并发送短信超时"))?;
    match send_result {
        Ok(payload) => {
            state.login.update_sms_payload(&id, Some(payload), None);
            Ok(Json(SmsStepResponse {
                session_id: id,
                status: "sms_sent".to_string(),
                recaptcha_url: None,
                message: Some("验证通过，验证码已发送".to_string()),
            }))
        }
        Err(Kind::NeedRecaptcha(url)) => {
            let new_token = recaptcha_token(&url);
            state.login.update_sms_payload(&id, None, new_token);
            Ok(Json(SmsStepResponse {
                session_id: id,
                status: "need_recaptcha".to_string(),
                recaptcha_url: Some(url),
                message: Some("验证未通过，请重新完成滑块验证".to_string()),
            }))
        }
        Err(error) => Err(ApiError::bad_gateway(format!("提交滑块验证失败: {error}"))),
    }
}

#[derive(Debug, Deserialize)]
pub struct SmsLoginRequest {
    code: u32,
}

pub async fn sms_login(
    State(state): State<ServiceRegister>,
    Path(id): Path<String>,
    Json(request): Json<SmsLoginRequest>,
) -> Result<Json<Value>, ApiError> {
    let session = state
        .login
        .sms_session(&id)
        .ok_or_else(|| ApiError::not_found("SMS login session not found"))?;
    let payload = session
        .payload
        .clone()
        .ok_or_else(|| ApiError::bad_request("请先发送短信验证码"))?;
    if request.code == 0 {
        return Err(ApiError::bad_request("验证码不能为空"));
    }
    let proxy = proxy(&state);
    let credential = Credential::new(proxy.as_deref());
    let info = tokio::time::timeout(
        Duration::from_secs(30),
        credential.login_by_sms(request.code, payload),
    )
    .await
    .map_err(|_| ApiError::bad_gateway("短信登录请求超时"))?
    .map_err(|error| ApiError::bad_gateway(format!("短信登录失败: {error}")))?;
    let path = finalize_login(&state, info)
        .await
        .map_err(ApiError::internal)?;
    state.login.remove_sms(&id);
    Ok(Json(json!({
        "ok": true,
        "credential_file": path.display().to_string(),
    })))
}

#[cfg(test)]
mod tests {
    use super::recaptcha_token;

    #[test]
    fn extracts_recaptcha_token_from_url() {
        let url = "https://example.com/captcha?recaptcha_token=abc123&other=1";
        assert_eq!(recaptcha_token(url).as_deref(), Some("abc123"));
        assert_eq!(recaptcha_token("https://example.com/captcha"), None);
    }
}

use bilidown_core::credential::{Credential, LoginInfo, save_login_info};
use dialoguer::theme::ColorfulTheme;
use dialoguer::{Input, Password, Select};
use image::Luma;
use qrcode::QrCode;
use qrcode::render::unicode;
use std::path::{Path, PathBuf};
use tracing::{info, warn};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn err(message: impl Into<String>) -> Box<dyn std::error::Error> {
    Box::new(std::io::Error::other(message.into()))
}

pub async fn login(user_cookie: &Path, proxy: Option<&str>) -> Result<()> {
    let methods = [
        "账号密码",
        "短信登录",
        "扫码登录",
        "浏览器登录",
        "网页Cookie登录1",
        "网页Cookie登录2",
    ];
    let selection = Select::with_theme(&ColorfulTheme::default())
        .with_prompt("选择一种登录方式")
        .default(1)
        .items(&methods)
        .interact()?;
    let credential = Credential::new(proxy);
    let info = match selection {
        0 => login_by_password(credential).await?,
        1 => login_by_sms(credential).await?,
        2 => login_by_qrcode(credential).await?,
        3 => login_by_browser(credential).await?,
        4 => login_by_web_cookies(credential).await?,
        _ => login_by_webqr_cookies(credential).await?,
    };
    save_login_info(user_cookie, &info).await?;
    info!("登录成功，凭据已保存到 {}", user_cookie.display());
    println!("登录成功，凭据已保存到 {}", user_cookie.display());
    Ok(())
}

fn build_login_qrcode(value: &serde_json::Value) -> Result<QrCode> {
    let raw_url = value["data"]["url"]
        .as_str()
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .ok_or_else(|| err(format!("获取登录二维码链接失败: {value}")))?;
    let qr_url = if let Some(rest) = raw_url.strip_prefix("https://") {
        format!("http://{rest}")
    } else {
        raw_url.to_string()
    };
    QrCode::new(qr_url).map_err(|e| err(format!("生成登录二维码失败: {e}")))
}

fn save_qrcode_image_with_fallback(
    image: &image::ImageBuffer<Luma<u8>, Vec<u8>>,
    primary: &Path,
    fallback: &Path,
) -> Option<PathBuf> {
    match image.save(primary) {
        Ok(()) => Some(primary.to_path_buf()),
        Err(primary_err) => match image.save(fallback) {
            Ok(()) => {
                warn!(
                    primary = %primary.display(),
                    fallback = %fallback.display(),
                    error = %primary_err,
                    "当前目录无法写入二维码图片，已保存到临时目录"
                );
                Some(fallback.to_path_buf())
            }
            Err(fallback_err) => {
                warn!(
                    primary = %primary.display(),
                    fallback = %fallback.display(),
                    %primary_err,
                    %fallback_err,
                    "保存二维码图片失败，请直接使用终端二维码扫码登录"
                );
                None
            }
        },
    }
}

async fn login_by_password(credential: Credential) -> Result<LoginInfo> {
    let username: String = Input::with_theme(&ColorfulTheme::default())
        .with_prompt("请输入账号")
        .interact()?;
    let password: String = Password::with_theme(&ColorfulTheme::default())
        .with_prompt("请输入密码")
        .interact()?;
    Ok(credential.login_by_password(&username, &password).await?)
}

async fn login_by_sms(credential: Credential) -> Result<LoginInfo> {
    let country_code: u32 = Input::with_theme(&ColorfulTheme::default())
        .with_prompt("请输入手机国家代码")
        .default(86)
        .interact_text()?;
    let phone: u64 = Input::with_theme(&ColorfulTheme::default())
        .with_prompt("请输入手机号")
        .interact_text()?;
    let res = credential
        .send_sms_handle_recaptcha(phone, country_code, |url| async move {
            println!("{url}");
            println!("请复制此链接至浏览器打开并启动开发者工具，完成滑动验证后查看网络请求");
            let challenge: String = Input::with_theme(&ColorfulTheme::default())
                .with_prompt("请输入get.php响应中的challenge值")
                .interact_text()
                .map_err(|e| e.to_string())?;
            let validate: String = Input::with_theme(&ColorfulTheme::default())
                .with_prompt("请输入ajax.php响应中的validate值")
                .interact_text()
                .map_err(|e| e.to_string())?;
            Ok((challenge, validate))
        })
        .await?;
    let code: u32 = Input::with_theme(&ColorfulTheme::default())
        .with_prompt("请输入验证码")
        .interact_text()?;
    Ok(credential.login_by_sms(code, res).await?)
}

async fn login_by_qrcode(credential: Credential) -> Result<LoginInfo> {
    let value = credential.get_qrcode().await?;
    let code = build_login_qrcode(&value)?;
    let image = code
        .render::<unicode::Dense1x2>()
        .dark_color(unicode::Dense1x2::Light)
        .light_color(unicode::Dense1x2::Dark)
        .build();
    println!("{image}");
    let image = code.render::<Luma<u8>>().build();
    let fallback_qr = std::env::temp_dir().join("bilidown_qrcode.png");
    if let Some(saved_path) =
        save_qrcode_image_with_fallback(&image, Path::new("qrcode.png"), &fallback_qr)
    {
        println!(
            "在Windows下建议使用Windows Terminal(支持utf8，可完整显示二维码)\n否则可能无法正常显示，此时请打开 {} 扫码",
            saved_path.display()
        );
    }
    Ok(credential.login_by_qrcode(value).await?)
}

async fn login_by_browser(credential: Credential) -> Result<LoginInfo> {
    let value = credential.get_qrcode().await?;
    println!(
        "{}",
        value["data"]["url"]
            .as_str()
            .ok_or_else(|| err(value.to_string()))?
    );
    println!("请复制此链接至浏览器中完成登录");
    Ok(credential.login_by_qrcode(value).await?)
}

async fn login_by_web_cookies(credential: Credential) -> Result<LoginInfo> {
    let sess_data: String = Input::with_theme(&ColorfulTheme::default())
        .with_prompt("请输入SESSDATA")
        .interact_text()?;
    let bili_jct: String = Input::with_theme(&ColorfulTheme::default())
        .with_prompt("请输入bili_jct")
        .interact_text()?;
    Ok(credential
        .login_by_web_cookies(&sess_data, &bili_jct)
        .await?)
}

async fn login_by_webqr_cookies(credential: Credential) -> Result<LoginInfo> {
    let sess_data: String = Input::with_theme(&ColorfulTheme::default())
        .with_prompt("请输入SESSDATA")
        .interact_text()?;
    let dede_user_id: String = Input::with_theme(&ColorfulTheme::default())
        .with_prompt("请输入DedeUserID")
        .interact_text()?;
    Ok(credential
        .login_by_web_qrcode(&sess_data, &dede_user_id)
        .await?)
}

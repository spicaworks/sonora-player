use crate::library::db::now_unix_secs;
use crate::spotify::matcher::SpotifyExternalTrack;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const REDIRECT_URI: &str = "http://127.0.0.1:18890/callback";
const SPOTIFY_SCOPES: &str =
    "user-read-private playlist-read-private playlist-read-collaborative user-library-read";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredTokens {
    access_token: String,
    refresh_token: Option<String>,
    expires_at: i64,
    display_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpotifyStatus {
    pub connected: bool,
    pub display_name: Option<String>,
    pub has_client_id: bool,
    pub taste_artist_count: usize,
    pub redirect_uri: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpotifyPlaylistSummary {
    pub id: String,
    pub name: String,
    pub track_count: u32,
    pub owner: String,
    pub is_liked_songs: bool,
}

pub fn load_status_summary(
    token_path: &Path,
    client_id: Option<&str>,
    taste_artist_count: usize,
) -> SpotifyStatus {
    let tokens = read_tokens(token_path);
    SpotifyStatus {
        connected: tokens.is_some(),
        display_name: tokens.and_then(|t| t.display_name),
        has_client_id: client_id.is_some_and(|s| !s.trim().is_empty()),
        taste_artist_count,
        redirect_uri: REDIRECT_URI.to_string(),
    }
}

pub fn disconnect(token_path: &Path) -> Result<(), String> {
    if token_path.exists() {
        fs::remove_file(token_path).map_err(|e| format!("清除 Spotify 授权失败: {e}"))?;
    }
    Ok(())
}

/// 启动 Spotify OAuth 2.0 PKCE 登录流程：拉起浏览器授权并监听本地回调换取 Token
pub async fn start_pkce_login(
    token_path: &Path,
    client_id: &str,
) -> Result<SpotifyStatus, String> {
    let cid = client_id.trim().to_string();
    if cid.is_empty() {
        return Err("请先填写你的 Spotify Client ID".to_string());
    }

    let verifier = random_pkce_string(64);
    let state = random_pkce_string(24);
    let mut hasher = Sha256::new();
    hasher.update(verifier.as_bytes());
    let challenge = URL_SAFE_NO_PAD.encode(hasher.finalize());

    let mut auth_url = url::Url::parse("https://accounts.spotify.com/authorize")
        .map_err(|e| format!("构造授权 URL 失败: {e}"))?;
    auth_url
        .query_pairs_mut()
        .append_pair("client_id", &cid)
        .append_pair("response_type", "code")
        .append_pair("redirect_uri", REDIRECT_URI)
        .append_pair("code_challenge_method", "S256")
        .append_pair("code_challenge", &challenge)
        .append_pair("state", &state)
        .append_pair("scope", SPOTIFY_SCOPES);

    let url_str = auth_url.to_string();
    let expected_state = state.clone();

    // 在专用阻塞线程绑定 18890 端口并拉起默认浏览器
    let code = tauri::async_runtime::spawn_blocking(move || -> Result<String, String> {
        let listener = TcpListener::bind("127.0.0.1:18890").map_err(|e| {
            format!("无法监听本地回调端口 127.0.0.1:18890（请确认无端口冲突）: {e}")
        })?;
        listener
            .set_nonblocking(false)
            .ok();

        open_system_browser(&url_str)?;

        let deadline = std::time::Instant::now() + Duration::from_secs(180);
        loop {
            if std::time::Instant::now() > deadline {
                return Err("Spotify 授权超时（180秒内未收到浏览器回调）".to_string());
            }
            let (mut stream, _) = listener
                .accept()
                .map_err(|e| format!("接收回调连接失败: {e}"))?;
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req_text = String::from_utf8_lossy(&buf[..n]);
            let Some(first_line) = req_text.lines().next() else {
                continue;
            };
            let path_part = first_line.split_whitespace().nth(1).unwrap_or("/");
            if !path_part.starts_with("/callback") {
                let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
                continue;
            }

            let parsed = url::Url::parse(&format!("http://127.0.0.1:18890{path_part}"))
                .map_err(|e| format!("解析回调参数失败: {e}"))?;
            let mut code_opt = None;
            let mut state_opt = None;
            let mut err_opt = None;
            for (k, v) in parsed.query_pairs() {
                if k == "code" {
                    code_opt = Some(v.into_owned());
                } else if k == "state" {
                    state_opt = Some(v.into_owned());
                } else if k == "error" {
                    err_opt = Some(v.into_owned());
                }
            }

            if let Some(err) = err_opt {
                let body = format!(
                    "<html><meta charset='utf-8'><body style='font-family:sans-serif;background:#111;color:#eee;padding:48px;text-align:center'><h2>Spotify 授权未完成</h2><p>原因：{err}</p></body></html>"
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
                return Err(format!("Spotify 拒绝或取消授权: {err}"));
            }

            if state_opt.as_deref() != Some(&expected_state) {
                return Err("OAuth state 校验失败".to_string());
            }

            if let Some(c) = code_opt {
                let body = "<html><meta charset='utf-8'><body style='font-family:sans-serif;background:#0b0b0e;color:#f5f5f7;padding:56px;text-align:center'><h2 style='color:#e5b869'>Sonora 已成功连接 Spotify</h2><p>你可以关闭此浏览器标签页并返回 Sonora 继续使用。</p></body></html>";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
                return Ok(c);
            }
        }
    })
    .await
    .map_err(|e| format!("授权任务异常: {e}"))??;

    // 换取 Access Token
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| format!("初始化 HTTP 客户端失败: {e}"))?;

    let token_resp = client
        .post("https://accounts.spotify.com/api/token")
        .form(&[
            ("client_id", cid.as_str()),
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", REDIRECT_URI),
            ("code_verifier", verifier.as_str()),
        ])
        .send()
        .await
        .map_err(|e| format!("请求 Spotify Token 失败: {e}"))?;

    if !token_resp.status().is_success() {
        let code_num = token_resp.status();
        return Err(format!("换取 Spotify Token 被拒绝 (HTTP {code_num})"));
    }

    let payload: serde_json::Value = token_resp
        .json()
        .await
        .map_err(|e| format!("解析 Spotify Token 响应失败: {e}"))?;
    let access = payload["access_token"]
        .as_str()
        .ok_or_else(|| "Spotify 响应缺少 access_token".to_string())?
        .to_string();
    let refresh = payload["refresh_token"].as_str().map(|s| s.to_string());
    let expires_in = payload["expires_in"].as_i64().unwrap_or(3600);

    // 拉取用户昵称
    let display_name = fetch_profile_name(&client, &access).await;
    let stored = StoredTokens {
        access_token: access,
        refresh_token: refresh,
        expires_at: now_unix_secs() + expires_in - 60,
        display_name: display_name.clone(),
    };
    write_tokens(token_path, &stored)?;

    Ok(SpotifyStatus {
        connected: true,
        display_name,
        has_client_id: true,
        taste_artist_count: 0,
        redirect_uri: REDIRECT_URI.to_string(),
    })
}

async fn get_valid_access_token(
    client: &reqwest::Client,
    token_path: &Path,
    client_id: &str,
) -> Result<String, String> {
    let mut stored = read_tokens(token_path)
        .ok_or_else(|| "尚未连接 Spotify 账号，请先完成授权登录".to_string())?;
    if now_unix_secs() < stored.expires_at {
        return Ok(stored.access_token);
    }

    let Some(ref rt) = stored.refresh_token else {
        return Err("Spotify 授权已过期，请重新登录".to_string());
    };
    let resp = client
        .post("https://accounts.spotify.com/api/token")
        .form(&[
            ("client_id", client_id.trim()),
            ("grant_type", "refresh_token"),
            ("refresh_token", rt.as_str()),
        ])
        .send()
        .await
        .map_err(|e| format!("刷新 Spotify Token 失败: {e}"))?;

    if !resp.status().is_success() {
        return Err("刷新 Spotify 授权失败，请重新登录".to_string());
    }
    let json: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| format!("解析刷新响应失败: {e}"))?;
    let new_access = json["access_token"]
        .as_str()
        .ok_or_else(|| "刷新响应缺少 access_token".to_string())?
        .to_string();
    stored.access_token = new_access.clone();
    if let Some(new_rt) = json["refresh_token"].as_str() {
        stored.refresh_token = Some(new_rt.to_string());
    }
    stored.expires_at = now_unix_secs() + json["expires_in"].as_i64().unwrap_or(3600) - 60;
    write_tokens(token_path, &stored)?;
    Ok(new_access)
}

pub async fn fetch_user_playlists(
    token_path: &Path,
    client_id: &str,
) -> Result<Vec<SpotifyPlaylistSummary>, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| format!("构建 HTTP 客户端失败: {e}"))?;
    let token = get_valid_access_token(&client, token_path, client_id).await?;

    let mut out = vec![SpotifyPlaylistSummary {
        id: "__liked__".to_string(),
        name: "已点赞的歌曲 (Liked Songs)".to_string(),
        track_count: 0,
        owner: "Spotify".to_string(),
        is_liked_songs: true,
    }];

    // 查询 Liked Songs 总数
    if let Ok(r) = client
        .get("https://api.spotify.com/v1/me/tracks?limit=1")
        .bearer_auth(&token)
        .send()
        .await
    {
        if let Ok(j) = r.json::<serde_json::Value>().await {
            if let Some(tot) = j["total"].as_u64() {
                out[0].track_count = tot as u32;
            }
        }
    }

    let mut next_url = Some("https://api.spotify.com/v1/me/playlists?limit=50".to_string());
    while let Some(url) = next_url.take() {
        let resp = client
            .get(&url)
            .bearer_auth(&token)
            .send()
            .await
            .map_err(|e| format!("拉取 Spotify 歌单失败: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("Spotify API 返回状态 {}", resp.status()));
        }
        let json: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("解析歌单 JSON 失败: {e}"))?;
        if let Some(items) = json["items"].as_array() {
            for item in items {
                let Some(id) = item["id"].as_str() else { continue };
                let name = item["name"].as_str().unwrap_or("未命名歌单").to_string();
                let count = item["tracks"]["total"].as_u64().unwrap_or(0) as u32;
                let owner = item["owner"]["display_name"]
                    .as_str()
                    .unwrap_or("Spotify")
                    .to_string();
                out.push(SpotifyPlaylistSummary {
                    id: id.to_string(),
                    name,
                    track_count: count,
                    owner,
                    is_liked_songs: false,
                });
            }
        }
        next_url = json["next"].as_str().map(|s| s.to_string());
    }

    Ok(out)
}

pub async fn fetch_playlist_tracks(
    token_path: &Path,
    client_id: &str,
    playlist_id: &str,
    is_liked_songs: bool,
) -> Result<Vec<SpotifyExternalTrack>, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| format!("构建 HTTP 客户端失败: {e}"))?;
    let token = get_valid_access_token(&client, token_path, client_id).await?;

    let mut next_url = Some(if is_liked_songs {
        "https://api.spotify.com/v1/me/tracks?limit=50".to_string()
    } else {
        format!("https://api.spotify.com/v1/playlists/{playlist_id}/tracks?limit=50")
    });

    let mut tracks = Vec::new();
    while let Some(url) = next_url.take() {
        let resp = client
            .get(&url)
            .bearer_auth(&token)
            .send()
            .await
            .map_err(|e| format!("读取歌单曲目失败: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("读取 Spotify 曲目失败 (HTTP {})", resp.status()));
        }
        let json: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("解析曲目 JSON 失败: {e}"))?;
        if let Some(items) = json["items"].as_array() {
            for item in items {
                let t = &item["track"];
                if t.is_null() {
                    continue;
                }
                let Some(title) = t["name"].as_str() else {
                    continue;
                };
                let artist = t["artists"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|a| a["name"].as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default();
                let album = t["album"]["name"].as_str().unwrap_or("").to_string();
                let duration_ms = t["duration_ms"].as_u64();
                tracks.push(SpotifyExternalTrack {
                    title: title.to_string(),
                    artist,
                    album,
                    duration_ms,
                });
            }
        }
        next_url = json["next"].as_str().map(|s| s.to_string());
        if tracks.len() >= 1500 {
            break;
        }
    }

    Ok(tracks)
}

async fn fetch_profile_name(client: &reqwest::Client, access_token: &str) -> Option<String> {
    let resp = client
        .get("https://api.spotify.com/v1/me")
        .bearer_auth(access_token)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let json: serde_json::Value = resp.json().await.ok()?;
    json["display_name"]
        .as_str()
        .or_else(|| json["id"].as_str())
        .map(|s| s.to_string())
}

fn read_tokens(path: &Path) -> Option<StoredTokens> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str::<StoredTokens>(&raw).ok()
}

fn write_tokens(path: &Path, tokens: &StoredTokens) -> Result<(), String> {
    let json = serde_json::to_string_pretty(tokens)
        .map_err(|e| format!("序列化 Token 失败: {e}"))?;
    fs::write(path, json).map_err(|e| format!("保存 Token 失败: {e}"))?;
    Ok(())
}

fn random_pkce_string(len: usize) -> String {
    const CHARSET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~";
    let mut seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x85EB_CA6B_C2B2_AE35);
    let mut out = String::with_capacity(len);
    for _ in 0..len {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        out.push(CHARSET[(seed as usize) % CHARSET.len()] as char);
    }
    out
}

fn open_system_browser(url: &str) -> Result<(), String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let op: Vec<u16> = OsStr::new("open").encode_wide().chain(Some(0)).collect();
    let target: Vec<u16> = OsStr::new(url).encode_wide().chain(Some(0)).collect();
    let res = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(op.as_ptr()),
            PCWSTR(target.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    if res.0 as usize <= 32 {
        return Err("无法调用系统默认浏览器打开 Spotify 登录页".to_string());
    }
    Ok(())
}

use super::types::detect_media_mime;
use serde::Serialize;
use serde_json::Value;
use std::sync::OnceLock;
use std::time::Duration;

pub(crate) const DEFAULT_GIF_PROVIDER: &str = "klipy";
const DEFAULT_GIF_LIMIT: usize = 24;
const MAX_GIF_LIMIT: usize = 50;
const MAX_GIF_DOWNLOAD_BYTES: usize = 25 * 1024 * 1024;
const GIF_HTTP_TIMEOUT_SECS: u64 = 15;
const GIF_USER_AGENT: &str = concat!("Tauridium/", env!("CARGO_PKG_VERSION"));

const KLIPY_SEARCH_URL: &str = "https://api.klipy.com/v2/search";
const KLIPY_FEATURED_URL: &str = "https://api.klipy.com/v2/featured";
const GIPHY_SEARCH_URL: &str = "https://api.giphy.com/v1/gifs/search";
const GIPHY_TRENDING_URL: &str = "https://api.giphy.com/v1/gifs/trending";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct SignalGifConfig {
    pub provider: String,
    pub klipy_api_key: String,
    pub giphy_api_key: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct SignalGifItem {
    pub id: String,
    pub title: String,
    pub preview_url: String,
    pub media_url: String,
    pub content_type: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub provider: String,
}

pub(crate) struct DownloadedGif {
    pub bytes: Vec<u8>,
    pub content_type: String,
    pub file_name: String,
}

pub(crate) fn normalize_gif_provider(raw: &str) -> Result<&'static str, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "klipy" => Ok("klipy"),
        "giphy" => Ok("giphy"),
        other => Err(format!("Unsupported GIF provider: {other}")),
    }
}

fn provider_label(provider: &str) -> &'static str {
    if provider == "giphy" {
        "GIPHY"
    } else {
        "KLIPY"
    }
}

pub(crate) fn validate_gif_media_url(raw_url: &str) -> Result<reqwest::Url, String> {
    let url =
        reqwest::Url::parse(raw_url.trim()).map_err(|_| "GIF media URL is invalid".to_string())?;
    if url.scheme() != "https" {
        return Err("GIF media URL must use HTTPS".to_string());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("GIF media URL must not contain credentials".to_string());
    }
    if url.port().is_some() {
        return Err("GIF media URL must use the standard HTTPS port".to_string());
    }
    let host = url
        .host_str()
        .ok_or_else(|| "GIF media URL is missing a host".to_string())?
        .to_ascii_lowercase();
    let allowed = host == "klipy.com"
        || host.ends_with(".klipy.com")
        || host == "giphy.com"
        || host.ends_with(".giphy.com");
    if !allowed {
        return Err(format!("Blocked GIF media host: {host}"));
    }
    Ok(url)
}

fn gif_http_client() -> Result<&'static reqwest::Client, String> {
    static CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            let redirect_policy = reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().len() >= 3 {
                    return attempt.error("Too many GIF redirects");
                }
                if validate_gif_media_url(attempt.url().as_str()).is_err() {
                    return attempt.error("Blocked GIF redirect to untrusted host");
                }
                attempt.follow()
            });
            reqwest::Client::builder()
                .user_agent(GIF_USER_AGENT)
                .timeout(Duration::from_secs(GIF_HTTP_TIMEOUT_SECS))
                .redirect(redirect_policy)
                .build()
                .map_err(|error| format!("Unable to initialize GIF HTTP client: {error}"))
        })
        .as_ref()
        .map_err(Clone::clone)
}

pub(crate) async fn search_gifs(
    provider: &str,
    api_key: &str,
    query: &str,
    limit: Option<usize>,
) -> Result<Vec<SignalGifItem>, String> {
    let provider = normalize_gif_provider(provider)?;
    let label = provider_label(provider);
    let key = api_key.trim();
    if key.is_empty() {
        return Err(format!(
            "{label} API key is not configured. Open GIF settings to add your free key."
        ));
    }

    let limit_clamped = limit.unwrap_or(DEFAULT_GIF_LIMIT).clamp(1, MAX_GIF_LIMIT);
    let limit_str = limit_clamped.to_string();
    let trimmed_query = query.trim();
    let client = gif_http_client()?;

    let response = match provider {
        "klipy" => {
            let endpoint = if trimmed_query.is_empty() {
                KLIPY_FEATURED_URL
            } else {
                KLIPY_SEARCH_URL
            };
            let mut params = vec![
                ("key", key),
                ("limit", limit_str.as_str()),
                ("media_filter", "tinygif,mediumgif,gif,mp4,tinymp4,webp"),
                ("contentfilter", "low"),
            ];
            if !trimmed_query.is_empty() {
                params.push(("q", trimmed_query));
            }
            client
                .get(endpoint)
                .query(&params)
                .send()
                .await
                .map_err(|error| format!("Unable to reach {label}: {}", error.without_url()))?
        }
        "giphy" => {
            let endpoint = if trimmed_query.is_empty() {
                GIPHY_TRENDING_URL
            } else {
                GIPHY_SEARCH_URL
            };
            let mut params = vec![
                ("api_key", key),
                ("limit", limit_str.as_str()),
                ("rating", "pg-13"),
                ("bundle", "messaging_non_clips"),
            ];
            if !trimmed_query.is_empty() {
                params.push(("q", trimmed_query));
            }
            client
                .get(endpoint)
                .query(&params)
                .send()
                .await
                .map_err(|error| format!("Unable to reach {label}: {}", error.without_url()))?
        }
        _ => unreachable!(),
    };

    let status = response.status();
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Err(format!(
            "Invalid {label} API key. Open GIF settings to check your key."
        ));
    }
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return Err(format!(
            "{label} rate limit reached. Please wait a moment and try again."
        ));
    }
    if !status.is_success() {
        return Err(format!(
            "{label} request failed (HTTP {}).",
            status.as_u16()
        ));
    }

    let payload: Value = response
        .json()
        .await
        .map_err(|error| format!("Unable to parse {label} response: {}", error.without_url()))?;

    Ok(match provider {
        "klipy" => parse_klipy_response(&payload),
        "giphy" => parse_giphy_response(&payload),
        _ => Vec::new(),
    })
}

pub(crate) async fn download_gif_media(
    media_url: &str,
    title: Option<&str>,
) -> Result<DownloadedGif, String> {
    let url = validate_gif_media_url(media_url)?;
    let client = gif_http_client()?;
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|error| format!("Unable to download GIF: {}", error.without_url()))?;

    let status = response.status();
    if !status.is_success() {
        return Err(format!(
            "Unable to download GIF (HTTP {}).",
            status.as_u16()
        ));
    }
    if let Some(len) = response.content_length() {
        if len > MAX_GIF_DOWNLOAD_BYTES as u64 {
            return Err("Selected GIF exceeds the 25 MB download limit".to_string());
        }
    }

    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| format!("Unable to read GIF download: {}", error.without_url()))?
    {
        if bytes.len().saturating_add(chunk.len()) > MAX_GIF_DOWNLOAD_BYTES {
            return Err("Selected GIF exceeds the 25 MB download limit".to_string());
        }
        bytes.extend_from_slice(&chunk);
    }
    if bytes.is_empty() {
        return Err("Downloaded GIF was empty".to_string());
    }

    let detected = detect_media_mime(&bytes);
    let content_type = match detected {
        "video/mp4" | "video/webm" | "image/gif" | "image/webp" => detected.to_string(),
        _ => {
            return Err(
                "Selected GIF did not return a supported video or animated image format"
                    .to_string(),
            )
        }
    };
    let file_name = sanitize_gif_filename(title, &content_type);
    Ok(DownloadedGif {
        bytes,
        content_type,
        file_name,
    })
}

fn value_id_string(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| value.as_u64().map(|n| n.to_string()))
        .or_else(|| value.as_i64().map(|n| n.to_string()))
}

fn value_u32(value: &Value) -> Option<u32> {
    value
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .or_else(|| value.as_str().and_then(|s| s.trim().parse::<u32>().ok()))
        .filter(|n| *n > 0)
}

fn extract_klipy_format(formats: &Value, key: &str) -> Option<(String, Option<u32>, Option<u32>)> {
    let entry = formats.get(key)?;
    let url = entry.get("url").and_then(Value::as_str)?.trim();
    validate_gif_media_url(url).ok()?;
    let dims = entry.get("dims").and_then(Value::as_array);
    let width = dims.and_then(|d| d.first()).and_then(value_u32);
    let height = dims.and_then(|d| d.get(1)).and_then(value_u32);
    Some((url.to_owned(), width, height))
}

fn parse_klipy_response(payload: &Value) -> Vec<SignalGifItem> {
    let Some(results) = payload.get("results").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut items = Vec::with_capacity(results.len());
    for entry in results {
        if entry
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|t| t.eq_ignore_ascii_case("ad"))
        {
            continue;
        }
        let Some(id) = entry.get("id").and_then(value_id_string) else {
            continue;
        };
        let Some(formats) = entry.get("media_formats") else {
            continue;
        };

        let preview = ["tinygif", "webp", "mediumgif", "gif", "nanogif"]
            .into_iter()
            .find_map(|key| extract_klipy_format(formats, key));
        let Some((preview_url, width, height)) = preview else {
            continue;
        };

        let media = [
            ("mp4", "video/mp4"),
            ("tinymp4", "video/mp4"),
            ("loopedmp4", "video/mp4"),
            ("mediumgif", "image/gif"),
            ("gif", "image/gif"),
            ("tinygif", "image/gif"),
            ("webp", "image/webp"),
        ]
        .into_iter()
        .find_map(|(key, mime)| {
            extract_klipy_format(formats, key).map(|(url, w, h)| (url, mime, w, h))
        });
        let Some((media_url, content_type, media_w, media_h)) = media else {
            continue;
        };

        let title = entry
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                entry
                    .get("content_description")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or("GIF")
            .to_owned();

        items.push(SignalGifItem {
            id,
            title,
            preview_url,
            media_url,
            content_type: content_type.to_owned(),
            width: width.or(media_w),
            height: height.or(media_h),
            provider: "klipy".to_owned(),
        });
    }
    items
}

fn extract_giphy_field(
    images: &Value,
    rendition: &str,
    field: &str,
) -> Option<(String, Option<u32>, Option<u32>)> {
    let entry = images.get(rendition)?;
    let url = entry.get(field).and_then(Value::as_str)?.trim();
    validate_gif_media_url(url).ok()?;
    let width = entry.get("width").and_then(value_u32);
    let height = entry.get("height").and_then(value_u32);
    Some((url.to_owned(), width, height))
}

fn parse_giphy_response(payload: &Value) -> Vec<SignalGifItem> {
    let Some(data) = payload.get("data").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut items = Vec::with_capacity(data.len());
    for entry in data {
        let Some(id) = entry.get("id").and_then(value_id_string) else {
            continue;
        };
        let Some(images) = entry.get("images") else {
            continue;
        };

        let preview = [
            ("fixed_width", "webp"),
            ("fixed_width", "url"),
            ("fixed_height", "webp"),
            ("fixed_height", "url"),
            ("fixed_width_small", "webp"),
            ("fixed_width_small", "url"),
            ("downsized_medium", "url"),
            ("original", "webp"),
            ("original", "url"),
        ]
        .into_iter()
        .find_map(|(rendition, field)| extract_giphy_field(images, rendition, field));
        let Some((preview_url, width, height)) = preview else {
            continue;
        };

        let media = [
            ("original", "mp4", "video/mp4"),
            ("fixed_width", "mp4", "video/mp4"),
            ("fixed_height", "mp4", "video/mp4"),
            ("downsized_small", "mp4", "video/mp4"),
            ("downsized_medium", "url", "image/gif"),
            ("original", "url", "image/gif"),
            ("fixed_width", "url", "image/gif"),
        ]
        .into_iter()
        .find_map(|(rendition, field, mime)| {
            extract_giphy_field(images, rendition, field).map(|(url, w, h)| (url, mime, w, h))
        });
        let Some((media_url, content_type, media_w, media_h)) = media else {
            continue;
        };

        let title = entry
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("GIF")
            .to_owned();

        items.push(SignalGifItem {
            id,
            title,
            preview_url,
            media_url,
            content_type: content_type.to_owned(),
            width: width.or(media_w),
            height: height.or(media_h),
            provider: "giphy".to_owned(),
        });
    }
    items
}

fn sanitize_gif_filename(title: Option<&str>, content_type: &str) -> String {
    let ext = match content_type {
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "image/webp" => "webp",
        _ => "gif",
    };
    let mut slug = String::new();
    let mut last_dash = false;
    for ch in title.unwrap_or_default().chars() {
        if slug.len() >= 40 {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !slug.is_empty() && !last_dash {
            slug.push('-');
            last_dash = true;
        }
    }
    let clean = slug.trim_matches('-');
    if clean.is_empty() {
        format!("gif.{ext}")
    } else {
        format!("{clean}.{ext}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn gif_media_url_allowlist_accepts_official_cdns_and_blocks_others() {
        assert!(validate_gif_media_url("https://static.klipy.com/ii/abc/clip.mp4").is_ok());
        assert!(validate_gif_media_url("https://static2.klipy.com/ii/abc/anim.gif").is_ok());
        assert!(validate_gif_media_url("https://media1.giphy.com/media/abc/giphy.mp4").is_ok());
        assert!(validate_gif_media_url("https://i.giphy.com/media/abc/200w.webp").is_ok());

        assert!(validate_gif_media_url("http://static.klipy.com/ii/abc/clip.mp4").is_err());
        assert!(validate_gif_media_url("https://evil-klipy.com/a.mp4").is_err());
        assert!(validate_gif_media_url("https://giphy.com.evil.test/a.mp4").is_err());
        assert!(validate_gif_media_url("https://127.0.0.1/a.mp4").is_err());
        assert!(validate_gif_media_url("https://static.klipy.com:8443/a.mp4").is_err());
        assert!(validate_gif_media_url("https://user:pass@static.klipy.com/a.mp4").is_err());
    }

    #[test]
    fn parses_klipy_v2_results_and_skips_ads_and_untrusted_hosts() {
        let payload = json!({
            "results": [
                {
                    "id": "1001",
                    "type": "ad",
                    "title": "Sponsored",
                    "media_formats": {
                        "tinygif": { "url": "https://static.klipy.com/ad.gif", "dims": [200, 200] },
                        "mp4": { "url": "https://static.klipy.com/ad.mp4", "dims": [400, 400] }
                    }
                },
                {
                    "id": "1002",
                    "title": "Man Waving Hello",
                    "media_formats": {
                        "tinygif": { "url": "https://static.klipy.com/wave.gif", "dims": [220, 180] },
                        "mp4": { "url": "https://static.klipy.com/wave.mp4", "dims": [640, 520] }
                    }
                },
                {
                    "id": "1003",
                    "title": "Untrusted Host",
                    "media_formats": {
                        "tinygif": { "url": "https://evil.example/x.gif", "dims": [100, 100] },
                        "mp4": { "url": "https://evil.example/x.mp4", "dims": [100, 100] }
                    }
                }
            ]
        });

        let parsed = parse_klipy_response(&payload);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, "1002");
        assert_eq!(parsed[0].title, "Man Waving Hello");
        assert_eq!(parsed[0].preview_url, "https://static.klipy.com/wave.gif");
        assert_eq!(parsed[0].media_url, "https://static.klipy.com/wave.mp4");
        assert_eq!(parsed[0].content_type, "video/mp4");
        assert_eq!(parsed[0].width, Some(220));
        assert_eq!(parsed[0].height, Some(180));
        assert_eq!(parsed[0].provider, "klipy");
    }

    #[test]
    fn parses_giphy_v1_results_preferring_webp_preview_and_mp4_media() {
        let payload = json!({
            "data": [
                {
                    "id": "abc123",
                    "title": "Happy Dance GIF",
                    "images": {
                        "fixed_width": {
                            "url": "https://media2.giphy.com/media/abc123/200w.gif",
                            "webp": "https://media2.giphy.com/media/abc123/200w.webp",
                            "width": "200",
                            "height": "150"
                        },
                        "original": {
                            "url": "https://media2.giphy.com/media/abc123/giphy.gif",
                            "mp4": "https://media2.giphy.com/media/abc123/giphy.mp4",
                            "width": "480",
                            "height": "360"
                        }
                    }
                },
                {
                    "id": "gifonly",
                    "title": "",
                    "images": {
                        "fixed_width": {
                            "url": "https://media3.giphy.com/media/gifonly/200w.gif",
                            "width": "200",
                            "height": "200"
                        }
                    }
                }
            ]
        });

        let parsed = parse_giphy_response(&payload);
        assert_eq!(parsed.len(), 2);
        assert_eq!(
            parsed[0].preview_url,
            "https://media2.giphy.com/media/abc123/200w.webp"
        );
        assert_eq!(
            parsed[0].media_url,
            "https://media2.giphy.com/media/abc123/giphy.mp4"
        );
        assert_eq!(parsed[0].content_type, "video/mp4");
        assert_eq!(parsed[0].width, Some(200));
        assert_eq!(parsed[0].height, Some(150));

        assert_eq!(parsed[1].title, "GIF");
        assert_eq!(parsed[1].content_type, "image/gif");
    }

    #[test]
    fn sanitizes_gif_filenames() {
        assert_eq!(
            sanitize_gif_filename(Some("Greetings: Man Waving Hello!"), "video/mp4"),
            "greetings-man-waving-hello.mp4"
        );
        assert_eq!(sanitize_gif_filename(Some("🎉🎉"), "image/gif"), "gif.gif");
        assert_eq!(sanitize_gif_filename(None, "video/webm"), "gif.webm");
    }
}

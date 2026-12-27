use serde::Serialize;
use serde_json::Value;
use std::{net::Ipv4Addr, time::Duration};
use url::{Host, Url, form_urlencoded};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Chat {
    pub author: String,
    pub text: String,
    pub avatar: Option<String>,
    pub media: Option<Media>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum Media {
    Image(String),
    Video(String),
    YouTube {
        id: String,
        start: u64,
        portrait: bool,
    },
    Instagram(String),
    Twitter(String),
    TikTok(String),
    Invalid,
}

pub fn parse(raw: &str) -> Option<Chat> {
    let data: Value = serde_json::from_str(raw).ok()?;
    if data["type"] != "play_media" {
        return None;
    }
    let mut text = data["text"].as_str().unwrap_or_default().to_owned();
    let media = match &data["url"] {
        Value::Null => None,
        Value::String(s) if s.is_empty() => None,
        // Sans pièce jointe, le bot Discord met le premier mot dans le champ url.
        Value::String(s)
            if !s.contains("//") && Url::parse(s.trim_matches(['<', '>'])).is_err() =>
        {
            text = format!("{s} {text}").trim().to_owned();
            None
        }
        Value::String(s) => Some(classify(s)),
        _ => Some(Media::Invalid),
    };
    Some(Chat {
        author: data["author"]
            .as_str()
            .unwrap_or_default()
            .chars()
            .take(200)
            .collect(),
        text: text.chars().take(4000).collect(),
        avatar: data["avatar"].as_str().and_then(safe_url).map(Into::into),
        media: media.or_else(|| {
            text.split(|c: char| c.is_whitespace() || matches!(c, '<' | '>'))
                .find_map(|word| {
                    let link = word[word.find("http")?..]
                        .trim_end_matches(['.', ',', ')', ']', '!', '?', '"']);
                    youtube(&safe_url(link)?)
                })
        }),
    })
}

pub fn safe_url(raw: &str) -> Option<Url> {
    if raw.len() > 8192 {
        return None;
    }
    let raw = raw.trim();
    let link = raw
        .strip_prefix('<')
        .and_then(|s| s.strip_suffix('>'))
        .unwrap_or(raw);
    let url = Url::parse(link).ok()?;
    if !matches!(url.scheme(), "https" | "http")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    // shortcut: adresses littérales seulement, filtrer aussi à la connexion pour couvrir DNS et redirections.
    let local_v4 = |ip: Ipv4Addr| {
        ip.is_loopback() || ip.is_private() || ip.is_link_local() || ip.is_unspecified()
    };
    let local = match url.host()? {
        Host::Domain(_) => host_matches(&url, &["localhost"]),
        Host::Ipv4(ip) => local_v4(ip),
        Host::Ipv6(ip) => {
            ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_unique_local()
                || ip.is_unicast_link_local()
                || ip.to_ipv4().is_some_and(local_v4)
        }
    };
    (!local).then_some(url)
}

fn host_matches(url: &Url, domains: &[&str]) -> bool {
    let host = url.domain().unwrap_or_default().trim_end_matches('.');
    domains.iter().any(|d| {
        host.strip_suffix(d)
            .is_some_and(|p| p.is_empty() || p.ends_with('.'))
    })
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn seconds(mut time: &str) -> Option<u64> {
    if time.bytes().all(|b| b.is_ascii_digit()) {
        return time.parse().ok();
    }
    let mut total = 0u64;
    for (unit, multiplier) in [('h', 3600), ('m', 60), ('s', 1)] {
        if let Some((number, rest)) = time.split_once(unit) {
            total = total.checked_add(number.parse::<u64>().ok()?.checked_mul(multiplier)?)?;
            time = rest;
        }
    }
    time.is_empty().then_some(total)
}

fn youtube(url: &Url) -> Option<Media> {
    let query = |name: &str| {
        url.query_pairs()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    };
    let mut path = url.path_segments()?;
    let first = path.next()?;
    let id = if host_matches(url, &["youtu.be"]) {
        first.to_owned()
    } else if host_matches(url, &["youtube.com", "youtube-nocookie.com"]) {
        match first {
            "watch" if path.next().is_none() => query("v")?,
            "shorts" | "embed" | "live" | "v" => path.next()?.to_owned(),
            _ => return None,
        }
    } else {
        return None;
    };
    if id.len() != 11 || !valid_id(&id) {
        return None;
    }
    let start = query("start")
        .filter(|s| !s.is_empty())
        .or_else(|| query("t").filter(|s| !s.is_empty()))
        .or_else(|| {
            form_urlencoded::parse(url.fragment()?.as_bytes())
                .find(|(k, _)| k == "t")
                .map(|(_, v)| v.into_owned())
        })
        .as_deref()
        .and_then(seconds)
        .filter(|s| *s < 1 << 53)
        .unwrap_or_default();
    Some(Media::YouTube {
        id,
        start,
        portrait: first == "shorts",
    })
}

fn classify(raw: &str) -> Media {
    let Some(url) = safe_url(raw) else {
        return Media::Invalid;
    };
    if let Some(yt) = youtube(&url) {
        return yt;
    }
    if host_matches(
        &url,
        &[
            "twitter.com",
            "x.com",
            "fxtwitter.com",
            "vxtwitter.com",
            "fixupx.com",
            "fixvx.com",
        ],
    ) {
        let parts: Vec<_> = url.path().split('/').skip(1).collect();
        let id = match parts.as_slice() {
            ["i", "web", "status", id, ..] => id,
            [user, route, id, ..] if !user.is_empty() && route.eq_ignore_ascii_case("status") => id,
            _ => return Media::Invalid,
        };
        if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) {
            return Media::Twitter((*id).into());
        }
        return Media::Invalid;
    }
    if host_matches(&url, &["tiktok.com"]) {
        return Media::TikTok(url.into());
    }
    if host_matches(
        &url,
        &[
            "instagram.com",
            "kkinstagram.com",
            "kkclip.com",
            "ddinstagram.com",
            "instagramez.com",
            "fxinstagram.com",
            "uuinstagram.com",
        ],
    ) {
        let mut path = url.path().trim_end_matches('/').split('/').skip(1);
        let kind = match path.next() {
            Some("reels" | "reel") => "reel",
            Some(kind @ ("p" | "tv")) => kind,
            _ => return Media::Invalid,
        };
        let id = path.next().unwrap_or_default();
        if !valid_id(id) || path.next().is_some() {
            return Media::Invalid;
        }
        return Media::Instagram(format!(
            "https://www.instagram.com/{kind}/{id}/embed/captioned/"
        ));
    }
    let extension = url
        .path()
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "mp4" | "webm" | "ogg" | "mov" | "m4v" => Media::Video(url.into()),
        _ => Media::Image(url.into()),
    }
}

async fn fetch(request: reqwest::RequestBuilder) -> Option<Value> {
    let mut response = request
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| eprintln!("[Média] {:?}", e.without_url()))
        .ok()?;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if body.len() + chunk.len() > 1024 * 1024 {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).ok()
}

fn twitter_video(data: &Value) -> Option<String> {
    data["media_extended"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| matches!(item["type"].as_str(), Some("video" | "gif")))
        .chain(
            data["tweet"]["media"]["videos"]
                .as_array()
                .into_iter()
                .flatten(),
        )
        .find_map(|item| safe_url(item["url"].as_str()?).map(Into::into))
}

pub async fn resolve(media: Media) -> Option<String> {
    let client = reqwest::Client::builder()
        .user_agent(concat!("Livechat-Overlay/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(10))
        .https_only(true)
        .build()
        .ok()?;
    match media {
        Media::Twitter(id) => {
            for url in [
                format!("https://api.vxtwitter.com/i/status/{id}"),
                format!("https://api.fxtwitter.com/status/{id}"),
            ] {
                if let Some(video) = fetch(client.get(url))
                    .await
                    .as_ref()
                    .and_then(twitter_video)
                {
                    return Some(video);
                }
            }
            None
        }
        Media::TikTok(url) => {
            let data = fetch(
                client
                    .get("https://www.tikwm.com/api/")
                    .query(&[("url", url)]),
            )
            .await?;
            safe_url(data["data"]["play"].as_str()?).map(Into::into)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn discord_reassembles_text_and_preserves_attachment_signatures() {
        let chat = parse(r#"{"type":"play_media","url":"Bonjour","text":"les amis","author":"Alice","avatar":"https://cdn.discordapp.com/avatars/123/abc.png?size=128"}"#).unwrap();
        assert_eq!(chat.text, "Bonjour les amis");
        assert_eq!(chat.media, None);
        assert_eq!(
            chat.avatar.as_deref(),
            Some("https://cdn.discordapp.com/avatars/123/abc.png?size=128")
        );
        let chat = parse(
            r#"{"type":"play_media","url":"Regarde","text":"<https://youtu.be/M7lc1UVf-VE?t=30>"}"#,
        )
        .unwrap();
        assert!(matches!(chat.media, Some(Media::YouTube { start: 30, .. })));
        let chat =
            parse(r#"{"type":"play_media","url":"<https://x.com/name/status/123>","text":"ici"}"#)
                .unwrap();
        assert_eq!(chat.media, Some(Media::Twitter("123".into())));
        let url = "https://cdn.discordapp.com/attachments/123/456/clip.mp4?ex=ab&is=cd&hm=ab%2Fcd";
        let chat =
            parse(&json!({"type":"play_media","url":url,"text":"Une pièce jointe"}).to_string())
                .unwrap();
        assert_eq!(chat.media, Some(Media::Video(url.into())));
        assert_eq!(chat.text, "Une pièce jointe");
    }

    #[test]
    fn unsafe_urls_are_not_treated_as_plain_text_or_avatars() {
        for url in [
            "<javascript:alert(1)>",
            "//example.com/path",
            "https://user:pass@example.com/",
            "http://LOCALHOST.",
            "https://host.localhost/",
            "http://127.1",
            "http://0",
            "http://10.1.2.3",
            "http://172.31.0.2",
            "https://192.168.0.1",
            "http://169.254.1.1",
            "https://[::]",
            "https://[::1]",
            "https://[fc00::1]",
            "http://[fe80::2]",
            "http://[::ffff:127.0.0.1]",
            "http://[::ffff:c0a8:101]",
        ] {
            let raw = json!({"type":"play_media","url":url,"text":"https://youtu.be/M7lc1UVf-VE","avatar":url});
            let chat = parse(&raw.to_string()).unwrap();
            assert_eq!(chat.media, Some(Media::Invalid), "{url}");
            assert_eq!(chat.avatar, None, "{url}");
            assert_eq!(chat.text, "https://youtu.be/M7lc1UVf-VE");
        }
    }

    #[test]
    fn discord_text_with_punctuation() {
        for word in [":)", "12:30", "<:emote:123>"] {
            let raw = json!({"type":"play_media", "url":word, "text":"salut"});
            let chat = parse(&raw.to_string()).unwrap();
            assert_eq!(chat.text, format!("{word} salut"));
            assert_eq!(chat.media, None);
        }
    }

    #[test]
    fn malformed_messages_and_untrusted_fields() {
        for raw in ["?", "null", "[]", r#"{"type":"ping"}"#] {
            assert!(parse(raw).is_none());
        }
        let raw = json!({
            "type": "play_media", "author": "é".repeat(220),
            "text": "<script>".repeat(501), "avatar": "file:///C:/privé", "url": {}
        });
        let chat = parse(&raw.to_string()).unwrap();
        assert_eq!(chat.author, "é".repeat(200));
        assert_eq!(chat.text, "<script>".repeat(500));
        assert_eq!(chat.avatar, None);
        assert_eq!(chat.media, Some(Media::Invalid));
    }

    #[test]
    fn direct_media_and_unsafe_urls() {
        for url in [
            "file:///C:/secret",
            "javascript:alert(1)",
            "data:text/html,test",
            "https://user:pass@example.com",
            &format!("http://example.org/{}", "a".repeat(8192)),
        ] {
            assert_eq!(classify(url), Media::Invalid);
        }
        let video = "https://example.com/v.MP4?download=1";
        assert_eq!(classify(video), Media::Video(video.into()));
        assert!(
            matches!(classify(r#"https://example.com/i.gif?q=" onerror="test"#),
            Media::Image(url) if url.contains("%22"))
        );
    }

    #[test]
    fn youtube_variants_and_timestamps() {
        for url in [
            "https://www.youtube.com/watch?v=M7lc1UVf-VE&t=1m30s",
            "https://youtu.be/M7lc1UVf-VE?t=90",
            "https://m.youtube.com/shorts/M7lc1UVf-VE?start=90&t=12",
            "https://youtube.com/live/M7lc1UVf-VE#t=90",
            "https://www.youtube-nocookie.com/embed/M7lc1UVf-VE?start=90",
        ] {
            assert_eq!(
                classify(url),
                Media::YouTube {
                    id: "M7lc1UVf-VE".into(),
                    start: 90,
                    portrait: url.contains("/shorts/")
                }
            );
        }
        for url in [
            "https://youtube.com.evil.test/watch?v=M7lc1UVf-VE",
            "https://notyoutube.com/watch?v=M7lc1UVf-VE",
            "https://evil.test/youtube.com/watch?v=M7lc1UVf-VE",
            "https://youtube.com/watch?v=invalid",
        ] {
            assert!(youtube(&safe_url(url).unwrap()).is_none());
        }
        let chat = parse(
            r#"{"type":"play_media","text":"Voir (https://youtu.be/M7lc1UVf-VE?t=1h2m3s)."}"#,
        )
        .unwrap();
        assert!(matches!(
            chat.media,
            Some(Media::YouTube { start: 3723, .. })
        ));
        assert_eq!(seconds("18446744073709551615h"), None);
        assert_eq!(seconds("5s3m"), None);
    }

    #[test]
    fn social_links_are_canonicalized() {
        for url in [
            "https://x.com/name/status/123?s=20",
            "https://mobile.twitter.com/i/web/status/123/video/1",
        ] {
            assert_eq!(classify(url), Media::Twitter("123".into()));
        }
        assert_eq!(classify("https://x.com/name/status/123a"), Media::Invalid);
        let tiktok = "https://vm.tiktok.com/clip/";
        assert_eq!(classify(tiktok), Media::TikTok(tiktok.into()));
        assert_eq!(
            classify("https://kkclip.com/reels/abc_1/?source=web"),
            Media::Instagram("https://www.instagram.com/reel/abc_1/embed/captioned/".into())
        );
        assert_eq!(
            classify("https://www.instagram.com/p/a%2Fb/"),
            Media::Invalid
        );
    }

    #[test]
    fn twitter_checks_both_api_formats_and_filters_bad_results() {
        let url = "https://video.twimg.com/v.mp4";
        let vx = json!({"media_extended": [
            {"type":"image","url":"https://example.org/ignored"},
            {"type":"video","url":"file:///bad"},
            {"type":"gif","url":url}
        ]});
        let fx = json!({"tweet":{"media":{"videos":[{"url":url}]}}});
        for data in [vx, fx] {
            assert_eq!(twitter_video(&data).as_deref(), Some(url));
        }
    }
}

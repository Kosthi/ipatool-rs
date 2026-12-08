use crate::ipa::info::IpaMetadata;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LandingLang {
    #[default]
    En,
    Zh,
}

impl LandingLang {
    pub fn html_lang(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Zh => "zh-CN",
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Zh => "zh",
        }
    }
}

/// Resolves the initial landing page language from an optional URL query string
/// (`?lang=en` / `?lang=zh`) and HTTP `Accept-Language` header, defaulting to English.
pub fn detect_landing_lang(query: Option<&str>, accept_language: Option<&str>) -> LandingLang {
    if let Some(q) = query {
        for pair in q.split('&') {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            if k.eq_ignore_ascii_case("lang")
                && let Some(lang) = classify_lang_tag(v.trim())
            {
                return lang;
            }
        }
    }

    if let Some(header) = accept_language {
        let mut best: Option<(LandingLang, f32)> = None;
        for raw_item in header.split(',') {
            let item = raw_item.trim();
            if item.is_empty() {
                continue;
            }
            let mut parts = item.split(';');
            let tag = parts.next().unwrap_or("").trim();
            let Some(lang) = classify_lang_tag(tag) else {
                continue;
            };
            let mut q = 1.0_f32;
            for param in parts {
                if let Some(val) = param.trim().strip_prefix("q=")
                    && let Ok(parsed) = val.trim().parse::<f32>()
                {
                    q = parsed;
                }
            }
            if q <= 0.0 {
                continue;
            }
            if best.is_none_or(|(_, best_q)| q > best_q) {
                best = Some((lang, q));
            }
        }
        if let Some((lang, _)) = best {
            return lang;
        }
    }

    LandingLang::En
}

fn classify_lang_tag(tag: &str) -> Option<LandingLang> {
    let lower = tag.to_ascii_lowercase();
    if lower == "zh" || lower.starts_with("zh-") || lower.starts_with("zh_") || lower == "cn" {
        Some(LandingLang::Zh)
    } else if lower == "en" || lower.starts_with("en-") || lower.starts_with("en_") {
        Some(LandingLang::En)
    } else {
        None
    }
}

pub struct LandingPageParams<'a> {
    pub meta: &'a IpaMetadata,
    pub https_ping_url: &'a str,
    pub ca_cert_url: &'a str,
    pub itms_url: &'a str,
    pub ca_fingerprint: &'a str,
    pub lang: LandingLang,
}

pub fn render_landing_html(params: &LandingPageParams<'_>) -> String {
    let html_lang = params.lang.html_lang();
    let data_lang = params.lang.code();
    let title_html = escape_html(&params.meta.display_name);
    let bundle_html = escape_html(&params.meta.bundle_id);
    let version_display = match &params.meta.build_version {
        Some(build) if build != &params.meta.bundle_version => {
            format!("{} ({})", params.meta.bundle_version, build)
        }
        _ => params.meta.bundle_version.clone(),
    };
    let version_html = escape_html(&version_display);
    let size_html = format_size(params.meta.file_size);
    let fp_html = escape_html(params.ca_fingerprint);
    let ca_url_attr = escape_html(params.ca_cert_url);
    let itms_url_attr = escape_html(params.itms_url);

    let initial_status_text = match params.lang {
        LandingLang::En => "Checking local HTTPS certificate trust…",
        LandingLang::Zh => "正在检测本地 HTTPS 证书信任状态…",
    };

    let apple_id_banner = match &params.meta.apple_id {
        Some(email) => {
            let email_html = escape_html(email);
            format!(
                r#"<div class="hint"><span class="lang-en">Apple ID: <strong>{email_html}</strong> (ensure this account is signed in to the App Store on this device)</span><span class="lang-zh">Apple ID: <strong>{email_html}</strong>（请确保此设备 App Store 已登录该账号）</span></div>"#
            )
        }
        None => String::new(),
    };

    let ping_js = serde_json::to_string(params.https_ping_url).unwrap_or_else(|_| "\"\"".into());
    let itms_js = serde_json::to_string(params.itms_url).unwrap_or_else(|_| "\"\"".into());

    format!(
        r#"<!DOCTYPE html>
<html lang="{html_lang}" data-lang="{data_lang}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1, maximum-scale=1, viewport-fit=cover">
<title>{title_html} — ipatool OTA</title>
<style>
  :root {{
    color-scheme: dark;
    --bg: #13141c;
    --card: #1e2030;
    --card-border: #2f324a;
    --text: #eef0f8;
    --muted: #8f93ad;
    --accent: #7c6bff;
    --accent-press: #6554eb;
    --ok: #12c78f;
    --warn: #e8c547;
  }}
  * {{ box-sizing: border-box; -webkit-tap-highlight-color: transparent; }}
  html[data-lang="en"] .lang-zh {{ display: none !important; }}
  html[data-lang="zh"] .lang-en {{ display: none !important; }}
  body {{
    margin: 0;
    padding: 20px 16px 40px;
    font-family: -apple-system, BlinkMacSystemFont, "SF Pro Text", "Helvetica Neue", sans-serif;
    background: var(--bg);
    color: var(--text);
    display: flex;
    justify-content: center;
  }}
  .wrap {{ width: 100%; max-width: 440px; }}
  .top-bar {{
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    margin-bottom: 14px;
  }}
  .badge {{
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: 12px;
    font-weight: 600;
    line-height: 1.35;
    padding: 5px 10px;
    border-radius: 999px;
    background: rgba(232, 197, 71, 0.14);
    color: var(--warn);
    min-width: 0;
  }}
  .badge.ok {{
    background: rgba(18, 199, 143, 0.15);
    color: var(--ok);
  }}
  .lang-btn {{
    flex: 0 0 auto;
    appearance: none;
    font-family: inherit;
    background: rgba(255, 255, 255, 0.08);
    color: var(--text);
    border: 1px solid var(--card-border);
    border-radius: 999px;
    padding: 5px 11px;
    font-size: 12px;
    font-weight: 600;
    line-height: 1.2;
    cursor: pointer;
    transition: background 0.15s ease, transform 0.08s ease;
  }}
  .lang-btn:active {{
    transform: scale(0.96);
    background: rgba(255, 255, 255, 0.14);
  }}
  .card {{
    background: var(--card);
    border: 1px solid var(--card-border);
    border-radius: 18px;
    padding: 20px;
    margin-bottom: 14px;
  }}
  .app-title {{ font-size: 22px; font-weight: 700; margin: 0 0 4px; word-break: break-word; }}
  .meta {{ font-size: 13px; color: var(--muted); line-height: 1.6; word-break: break-word; }}
  .bundle-id {{ word-break: break-all; }}
  .hint {{
    margin-top: 12px;
    padding: 10px 12px;
    border-radius: 10px;
    background: rgba(124, 107, 255, 0.12);
    font-size: 12px;
    color: #cbc6ff;
    line-height: 1.5;
  }}
  .btn {{
    display: block;
    width: 100%;
    text-align: center;
    text-decoration: none;
    font-size: 16px;
    font-weight: 600;
    padding: 14px 16px;
    border-radius: 13px;
    margin-top: 14px;
    transition: transform 0.08s ease, background 0.15s ease;
  }}
  .btn:active {{ transform: scale(0.985); }}
  .btn-primary {{ background: var(--accent); color: #fff; }}
  .btn-primary:active {{ background: var(--accent-press); }}
  .btn-secondary {{
    background: rgba(255, 255, 255, 0.08);
    color: var(--text);
    border: 1px solid var(--card-border);
  }}
  .steps-title {{ font-size: 15px; font-weight: 700; margin: 0 0 10px; }}
  ol.steps {{
    margin: 12px 0 0;
    padding-left: 20px;
    font-size: 13px;
    color: var(--muted);
    line-height: 1.7;
  }}
  ol.steps strong {{ color: var(--text); }}
  .fp {{ font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 11px; color: var(--muted); margin-top: 10px; line-height: 1.5; }}
  .hidden {{ display: none; }}
  .footer-toggle {{
    text-align: center;
    font-size: 12px;
    color: var(--muted);
    margin-top: 10px;
  }}
  .footer-toggle a {{ color: var(--muted); text-decoration: underline; cursor: pointer; }}
</style>
</head>
<body>
<div class="wrap">
  <div class="top-bar">
    <div id="status-badge" class="badge">{initial_status_text}</div>
    <button id="lang-toggle" type="button" class="lang-btn" aria-label="Switch language">
      <span class="lang-en">中文</span><span class="lang-zh">EN</span>
    </button>
  </div>

  <div class="card">
    <h1 class="app-title">{title_html}</h1>
    <div class="meta">
      <span class="bundle-id">{bundle_html}</span><br>
      <span class="lang-en">Version {version_html} · {size_html}</span>
      <span class="lang-zh">版本 {version_html} · {size_html}</span>
    </div>
    {apple_id_banner}
    <a id="install-btn" class="btn btn-primary" href="{itms_url_attr}">
      <span class="lang-en">Install Over-the-Air</span>
      <span class="lang-zh">立即无线安装</span>
    </a>
  </div>

  <div id="ca-card" class="card">
    <div class="steps-title">
      <span class="lang-en">First-Time Setup: Trust Local Certificate</span>
      <span class="lang-zh">首次使用：信任一次性本地证书</span>
    </div>
    <div class="meta">
      <span class="lang-en">iOS wireless installation (itms-services) requires a trusted HTTPS connection. Complete this one-time setup on this device for instant installs in the future:</span>
      <span class="lang-zh">iOS 隔空安装 (itms-services) 强制要求受信任的 HTTPS 连接。只需在此设备配置一次，后续扫码即可秒装：</span>
    </div>
    <a class="btn btn-secondary" href="{ca_url_attr}">
      <span class="lang-en">① Download Local Root Certificate (CA)</span>
      <span class="lang-zh">① 下载本地信任证书 (CA)</span>
    </a>
    <ol class="steps lang-en">
      <li>Tap the button above, then tap <strong>Allow</strong> when prompted</li>
      <li>Open <strong>Settings</strong> → tap <strong>Profile Downloaded</strong> near the top → tap <strong>Install</strong></li>
      <li>Go to <strong>Settings → General → About → Certificate Trust Settings</strong> → enable full trust for <strong>ipatool Local OTA Root CA</strong></li>
    </ol>
    <ol class="steps lang-zh">
      <li>点击上方按钮并在弹窗点 <strong>允许</strong></li>
      <li>打开系统 <strong>设置</strong> → 顶部 <strong>已下载描述文件</strong> → 点击 <strong>安装</strong></li>
      <li>打开 <strong>设置 → 通用 → 关于本机 → 证书信任设置</strong> → 开启 <strong>ipatool Local OTA Root CA</strong></li>
    </ol>
    <div class="fp">
      <span class="lang-en">CA SHA-256 prefix: {fp_html}<br>Return to this page once enabled — the install prompt will open automatically.</span>
      <span class="lang-zh">CA SHA-256 指纹前缀: {fp_html}<br>配置完成后切回此页面，将自动唤起安装弹窗。</span>
    </div>
  </div>

  <div id="ca-toggle" class="footer-toggle hidden">
    <span class="lang-en">Install prompt didn’t appear? </span><span class="lang-zh">无法弹出安装框？</span><a id="ca-reinstall-link"><span class="lang-en">Reinstall local root certificate</span><span class="lang-zh">点此重新安装本地根证书</span></a>
  </div>
</div>

<script>
(function() {{
  var PING_URL = {ping_js};
  var ITMS_URL = {itms_js};
  var STATUS_TEXT = {{
    en: {{
      checking: "Checking local HTTPS certificate trust…",
      trusted: "✓ Local HTTPS certificate trusted — launching installer…",
      untrusted: "First-time setup: install & trust the local certificate below"
    }},
    zh: {{
      checking: "正在检测本地 HTTPS 证书信任状态…",
      trusted: "✓ 本地 HTTPS 证书已信任，正在唤起安装…",
      untrusted: "首次使用：请先安装并信任下方本地证书"
    }}
  }};

  var root = document.documentElement;
  var badge = document.getElementById("status-badge");
  var langBtn = document.getElementById("lang-toggle");
  var caCard = document.getElementById("ca-card");
  var caToggle = document.getElementById("ca-toggle");
  var reinstallLink = document.getElementById("ca-reinstall-link");

  var currentLang = root.getAttribute("data-lang") === "zh" ? "zh" : "en";
  var trustState = "checking";
  var launched = false;
  var pollTimer = null;

  function applyLang(lang, persist) {{
    currentLang = lang === "zh" ? "zh" : "en";
    root.setAttribute("data-lang", currentLang);
    root.setAttribute("lang", currentLang === "zh" ? "zh-CN" : "en");
    badge.textContent = STATUS_TEXT[currentLang][trustState];
    if (persist) {{
      try {{ localStorage.setItem("ipatool_ota_lang", currentLang); }} catch (e) {{}}
    }}
  }}

  if (!/[?&]lang=(en|zh|cn)/i.test(window.location.search)) {{
    try {{
      var saved = localStorage.getItem("ipatool_ota_lang");
      if (saved === "en" || saved === "zh") {{
        applyLang(saved, false);
      }}
    }} catch (e) {{}}
  }}

  langBtn.addEventListener("click", function() {{
    applyLang(currentLang === "zh" ? "en" : "zh", true);
  }});

  reinstallLink.addEventListener("click", function() {{
    caCard.classList.remove("hidden");
    caToggle.classList.add("hidden");
  }});

  function markTrusted(autoLaunch) {{
    trustState = "trusted";
    badge.className = "badge ok";
    badge.textContent = STATUS_TEXT[currentLang].trusted;
    caCard.classList.add("hidden");
    caToggle.classList.remove("hidden");
    if (pollTimer) {{
      clearInterval(pollTimer);
      pollTimer = null;
    }}
    if (autoLaunch && !launched) {{
      launched = true;
      setTimeout(function() {{
        window.location.href = ITMS_URL;
      }}, 120);
    }}
  }}

  function markUntrusted() {{
    trustState = "untrusted";
    badge.className = "badge";
    badge.textContent = STATUS_TEXT[currentLang].untrusted;
    caCard.classList.remove("hidden");
  }}

  function probeTrust(autoLaunch) {{
    fetch(PING_URL, {{ mode: "cors", cache: "no-store" }})
      .then(function(r) {{
        if (r.ok) {{
          markTrusted(autoLaunch);
        }} else {{
          markUntrusted();
        }}
      }})
      .catch(function() {{
        markUntrusted();
      }});
  }}

  probeTrust(true);
  pollTimer = setInterval(function() {{
    if (!launched) probeTrust(true);
  }}, 2000);

  document.addEventListener("visibilitychange", function() {{
    if (!document.hidden && !launched) probeTrust(true);
  }});
  window.addEventListener("focus", function() {{
    if (!launched) probeTrust(true);
  }});
}})();
</script>
</body>
</html>
"#
    )
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * KB;
    const GB: f64 = 1024.0 * MB;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_landing_language_from_query_and_accept_language() {
        assert_eq!(detect_landing_lang(None, None), LandingLang::En);
        assert_eq!(
            detect_landing_lang(None, Some("en-US,en;q=0.9")),
            LandingLang::En
        );
        assert_eq!(
            detect_landing_lang(None, Some("zh-CN,zh-Hans;q=0.9,en;q=0.8")),
            LandingLang::Zh
        );
        assert_eq!(
            detect_landing_lang(None, Some("en-US,en;q=0.9,zh-CN;q=0.8")),
            LandingLang::En
        );
        assert_eq!(
            detect_landing_lang(None, Some("fr-FR,zh-TW;q=0.7,en;q=0.5")),
            LandingLang::Zh
        );
        assert_eq!(
            detect_landing_lang(None, Some("ja-JP,fr;q=0.8")),
            LandingLang::En
        );

        // Explicit query parameter overrides Accept-Language
        assert_eq!(
            detect_landing_lang(Some("lang=en"), Some("zh-CN,zh;q=0.9")),
            LandingLang::En
        );
        assert_eq!(
            detect_landing_lang(Some("foo=1&lang=zh"), Some("en-US,en;q=0.9")),
            LandingLang::Zh
        );
    }

    #[test]
    fn renders_bilingual_landing_html_with_selected_initial_lang() {
        let meta = IpaMetadata {
            display_name: "Demo App".into(),
            bundle_id: "com.example.demo".into(),
            bundle_version: "2.0.0".into(),
            build_version: Some("200".into()),
            file_size: 10 * 1024 * 1024,
            apple_id: Some("user@example.com".into()),
            external_version_id: None,
            has_sinf: true,
        };

        let en_html = render_landing_html(&LandingPageParams {
            meta: &meta,
            https_ping_url: "https://192.168.1.2:8443/tok/ping",
            ca_cert_url: "/tok/ca.cer",
            itms_url: "itms-services://?action=download-manifest&url=https%3A%2F%2F192.168.1.2%3A8443%2Ftok%2Fmanifest.plist",
            ca_fingerprint: "AA:BB:CC",
            lang: LandingLang::En,
        });
        assert!(en_html.contains(r#"<html lang="en" data-lang="en">"#));
        assert!(en_html.contains("Checking local HTTPS certificate trust…"));
        assert!(en_html.contains("Install Over-the-Air"));
        assert!(en_html.contains("Certificate Trust Settings"));
        assert!(en_html.contains("立即无线安装"));

        let zh_html = render_landing_html(&LandingPageParams {
            meta: &meta,
            https_ping_url: "https://192.168.1.2:8443/tok/ping",
            ca_cert_url: "/tok/ca.cer",
            itms_url: "itms-services://?action=download-manifest&url=https%3A%2F%2F192.168.1.2%3A8443%2Ftok%2Fmanifest.plist",
            ca_fingerprint: "AA:BB:CC",
            lang: LandingLang::Zh,
        });
        assert!(zh_html.contains(r#"<html lang="zh-CN" data-lang="zh">"#));
        assert!(zh_html.contains("正在检测本地 HTTPS 证书信任状态…"));
    }
}

use crate::disk::BuiltDiskFormat;
use anyhow::{Context, Result};
use std::fs;
use std::path::Path;

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_owned();
    }
    let keep = max_chars.saturating_sub(3);
    let prefix: String = s.chars().take(keep).collect();
    format!("{prefix}...")
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn markdown_alt_escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('[', "\\[")
        .replace(']', "\\]")
}

pub struct PreviewConfig<'a> {
    pub title: &'a str,
    pub description: &'a str,
    pub command: &'a str,
    pub demo_url: Option<&'a str>,
    pub sample_files: &'a [String],
    pub disk_format: BuiltDiskFormat,
    pub include_coi: bool,
}

pub fn generate_preview_and_snippet(cfg: &PreviewConfig<'_>, out_dir: &Path) -> Result<()> {
    let title_short = truncate_chars(cfg.title, 42);
    let desc_raw = if cfg.description.is_empty() {
        "Interactive Linux terminal demo running in your browser"
    } else {
        cfg.description
    };
    let desc_short = truncate_chars(desc_raw, 64);
    let cmd_short = truncate_chars(cfg.command, 50);

    let files_raw = if cfg.sample_files.is_empty() {
        "README.txt".to_string()
    } else {
        let shown: Vec<&str> = cfg
            .sample_files
            .iter()
            .take(4)
            .map(|s| s.as_str())
            .collect();
        let mut s = shown.join("   ");
        if cfg.sample_files.len() > 4 {
            s.push_str(&format!("   (+{} more)", cfg.sample_files.len() - 4));
        }
        s
    };
    let files_short = truncate_chars(&files_raw, 60);

    let title = xml_escape(&title_short);
    let desc = xml_escape(&desc_short);
    let cmd = xml_escape(&cmd_short);
    let files_line = xml_escape(&files_short);

    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="880" height="460" viewBox="0 0 880 460" role="img" aria-label="{title} live browser terminal demo">
  <defs>
    <linearGradient id="bg-grad" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="#0d1117"/>
      <stop offset="100%" stop-color="#161b22"/>
    </linearGradient>
    <linearGradient id="cta-grad" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="#2ea043"/>
      <stop offset="100%" stop-color="#238636"/>
    </linearGradient>
    <filter id="shadow" x="-10%" y="-10%" width="120%" height="120%">
      <feDropShadow dx="0" dy="10" stdDeviation="16" flood-color="#000000" flood-opacity="0.55"/>
    </filter>
  </defs>

  <!-- Outer card -->
  <rect x="8" y="8" width="864" height="444" rx="14" fill="url(#bg-grad)" stroke="#30363d" stroke-width="1.5"/>

  <!-- Window top bar -->
  <rect x="8" y="8" width="864" height="48" rx="14" fill="#1c2128"/>
  <rect x="8" y="40" width="864" height="16" fill="#1c2128"/>
  <line x1="8" y1="56" x2="872" y2="56" stroke="#30363d" stroke-width="1"/>

  <!-- Window chrome dots -->
  <circle cx="34" cy="32" r="6" fill="#ff5f56"/>
  <circle cx="54" cy="32" r="6" fill="#ffbd2e"/>
  <circle cx="74" cy="32" r="6" fill="#27c93f"/>

  <!-- Window title -->
  <text x="440" y="38" text-anchor="middle" fill="#e6edf3" font-family="-apple-system, BlinkMacSystemFont, 'Segoe UI', Helvetica, Arial, sans-serif" font-size="16" font-weight="600">{title} - Interactive Browser Demo</text>

  <!-- Terminal body background -->
  <rect x="24" y="72" width="832" height="328" rx="8" fill="#0b0f14" stroke="#21262d" stroke-width="1"/>

  <!-- Simulated terminal text -->
  <g font-family="ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace" font-size="17">
    <text x="46" y="112" fill="#8b949e"># {desc}</text>
    <text x="46" y="148">
      <tspan fill="#58a6ff">/demo/work</tspan>
      <tspan fill="#8b949e"> $ </tspan>
      <tspan fill="#e6edf3">ls</tspan>
    </text>
    <text x="46" y="178" fill="#79c0ff">{files_line}</text>
    <text x="46" y="218">
      <tspan fill="#58a6ff">/demo/work</tspan>
      <tspan fill="#8b949e"> $ </tspan>
      <tspan fill="#56d364" font-weight="600">{cmd}</tspan>
      <tspan fill="#58a6ff"> █</tspan>
    </text>
  </g>

  <!-- Centered Play CTA -->
  <g filter="url(#shadow)">
    <rect x="220" y="266" width="440" height="92" rx="46" fill="url(#cta-grad)" stroke="#56d364" stroke-width="1.5"/>
    <circle cx="272" cy="312" r="28" fill="#ffffff" fill-opacity="0.16"/>
    <polygon points="264,297 264,327 288,312" fill="#ffffff"/>
    <text x="316" y="307" fill="#ffffff" font-family="-apple-system, BlinkMacSystemFont, 'Segoe UI', Helvetica, Arial, sans-serif" font-size="22" font-weight="700">Try Live in Browser</text>
    <text x="316" y="331" fill="#e6edf3" font-family="-apple-system, BlinkMacSystemFont, 'Segoe UI', Helvetica, Arial, sans-serif" font-size="14">Click to launch interactive Linux terminal</text>
  </g>

  <!-- Bottom caption -->
  <text x="440" y="428" text-anchor="middle" fill="#8b949e" font-family="-apple-system, BlinkMacSystemFont, 'Segoe UI', Helvetica, Arial, sans-serif" font-size="14">Powered by unkernel (Linux on WebAssembly) · Packaged with cli2web</text>
</svg>
"##
    );

    fs::write(out_dir.join("preview.svg"), svg).context("write preview.svg")?;

    let demo_url = cfg
        .demo_url
        .unwrap_or("https://<YOUR_GITHUB_USER>.github.io/<YOUR_REPO>/");
    let preview_rel = if cfg.demo_url.is_some() {
        format!("{}/preview.svg", demo_url.trim_end_matches('/'))
    } else {
        "./dist/preview.svg".to_string()
    };

    let title_md = markdown_alt_escape(cfg.title);
    let title_html = xml_escape(cfg.title);
    let disk_note = match cfg.disk_format {
        BuiltDiskFormat::Ext4 => "`demo.ext4` is fetched lazily with HTTP Range requests",
        BuiltDiskFormat::Tar => "`demo.tar` is extracted into guest tmpfs",
    };
    let deploy_note = if cfg.include_coi {
        format!(
            "No backend server is required; {disk_note} and `coi-serviceworker.min.js` enables cross-origin isolation automatically."
        )
    } else {
        format!("No backend server is required; {disk_note}.")
    };

    let snippet = format!(
        r#"# GitHub README Snippet

Paste this single line into your project's `README.md`:

```markdown
[![Try {title_md} live in your browser]({preview_rel})]({demo_url})
```

Or with a centered preview card and launch link:

```html
<p align="center">
  <a href="{demo_url}">
    <img src="{preview_rel}" alt="Try {title_html} live in your browser" width="720" />
  </a>
  <br />
  <a href="{demo_url}"><strong>▶ Launch Interactive Browser Demo</strong></a>
  · Powered by <a href="https://github.com/pithings/unkernel">unkernel</a> (Linux on WebAssembly)
</p>
```

## Deploy to GitHub Pages

Upload the contents of this output directory to your `gh-pages` branch (or deploy with GitHub Actions `actions/deploy-pages`), then enable GitHub Pages in **Settings -> Pages**.
{deploy_note}
"#,
        title_md = title_md,
        title_html = title_html,
        preview_rel = preview_rel,
        demo_url = demo_url,
        deploy_note = deploy_note,
    );

    fs::write(out_dir.join("README-SNIPPET.md"), snippet).context("write README-SNIPPET.md")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_chars_respects_unicode_boundary() {
        assert_eq!(truncate_chars("hello", 10), "hello");
        assert_eq!(truncate_chars("abcdefghij", 7), "abcd...");
        assert_eq!(truncate_chars("あいうえおかき", 5), "あい...");
    }

    #[test]
    fn snippet_escapes_title_and_matches_options() {
        let dir = tempfile::tempdir().unwrap();
        generate_preview_and_snippet(
            &PreviewConfig {
                title: r#"a"b]c"#,
                description: "desc",
                command: "demo",
                demo_url: Some("https://example.com/demo/"),
                sample_files: &[],
                disk_format: BuiltDiskFormat::Tar,
                include_coi: false,
            },
            dir.path(),
        )
        .unwrap();

        let snippet = fs::read_to_string(dir.path().join("README-SNIPPET.md")).unwrap();
        assert!(
            snippet.contains(r#"alt="Try a&quot;b]c live in your browser""#),
            "{snippet}"
        );
        assert!(
            snippet.contains(r#"[![Try a"b\]c live in your browser]"#),
            "{snippet}"
        );
        assert!(!snippet.contains("demo.ext4"), "{snippet}");
        assert!(!snippet.contains("coi-serviceworker"), "{snippet}");
        assert!(snippet.contains("demo.tar"), "{snippet}");
    }
}

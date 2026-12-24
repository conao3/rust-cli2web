use crate::disk::BuiltDiskFormat;
use anyhow::{Context, Result};
use std::borrow::Cow;
use std::fs;
use std::path::{Component, Path, PathBuf};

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

fn markdown_url_escape(s: &str) -> String {
    s.replace('(', "%28").replace(')', "%29")
}

fn default_preview_rel(out_dir: &Path) -> String {
    let rel_dir: Cow<'_, Path> = if out_dir.is_relative() {
        Cow::Borrowed(out_dir)
    } else if let Ok(cwd) = std::env::current_dir()
        && let Ok(stripped) = out_dir.strip_prefix(&cwd)
    {
        Cow::Borrowed(stripped)
    } else if let Some(name) = out_dir.file_name() {
        Cow::Owned(PathBuf::from(name))
    } else {
        Cow::Borrowed(Path::new(""))
    };

    let joined = rel_dir.join("preview.svg");
    let mut parts: Vec<String> = Vec::new();
    let mut leading_parents = 0usize;
    for comp in joined.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.pop().is_none() {
                    leading_parents += 1;
                }
            }
            Component::Normal(seg) => {
                parts.push(seg.to_string_lossy().into_owned());
            }
            Component::RootDir | Component::Prefix(_) => {}
        }
    }
    if leading_parents > 0 {
        let mut prefix = vec!["..".to_string(); leading_parents];
        prefix.extend(parts);
        prefix.join("/")
    } else {
        format!("./{}", parts.join("/"))
    }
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

    let files_raw = {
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
    let (listing, cmd_y) = if cfg.sample_files.is_empty() {
        (String::new(), 148)
    } else {
        (
            format!(
                r##"    <text x="46" y="148">
      <tspan fill="#58a6ff">/demo/work</tspan>
      <tspan fill="#8b949e"> $ </tspan>
      <tspan fill="#e6edf3">ls</tspan>
    </text>
    <text x="46" y="178" fill="#79c0ff">{files_line}</text>
"##
            ),
            218,
        )
    };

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
{listing}    <text x="46" y="{cmd_y}">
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
  <text x="440" y="428" text-anchor="middle" fill="#8b949e" font-family="-apple-system, BlinkMacSystemFont, 'Segoe UI', Helvetica, Arial, sans-serif" font-size="14">Powered by unkernel (Linux on WebAssembly) | Packaged with cli2web</text>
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
        default_preview_rel(out_dir)
    };

    let title_md = markdown_alt_escape(cfg.title);
    let title_html = xml_escape(cfg.title);
    let preview_md = markdown_url_escape(&preview_rel);
    let demo_url_md = markdown_url_escape(demo_url);
    let preview_html = xml_escape(&preview_rel);
    let demo_url_html = xml_escape(demo_url);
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
[![Try {title_md} live in your browser]({preview_md})]({demo_url_md})
```

Or with a centered preview card and launch link:

```html
<p align="center">
  <a href="{demo_url_html}">
    <img src="{preview_html}" alt="Try {title_html} live in your browser" width="720" />
  </a>
  <br />
  <a href="{demo_url_html}"><strong>▶ Launch Interactive Browser Demo</strong></a>
  | Powered by <a href="https://github.com/pithings/unkernel">unkernel</a> (Linux on WebAssembly)
</p>
```

## Deploy to GitHub Pages

Upload the contents of this output directory to your `gh-pages` branch (or deploy with GitHub Actions `actions/deploy-pages`), then enable GitHub Pages in **Settings -> Pages**.
{deploy_note}
"#,
        title_md = title_md,
        title_html = title_html,
        preview_md = preview_md,
        demo_url_md = demo_url_md,
        preview_html = preview_html,
        demo_url_html = demo_url_html,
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
    fn preview_lists_sample_files_only_when_present() {
        let dir = tempfile::tempdir().unwrap();
        let render = |sample_files: &[String]| {
            generate_preview_and_snippet(
                &PreviewConfig {
                    title: "demo",
                    description: "desc",
                    command: "demo",
                    demo_url: None,
                    sample_files,
                    disk_format: BuiltDiskFormat::Tar,
                    include_coi: false,
                },
                dir.path(),
            )
            .unwrap();
            fs::read_to_string(dir.path().join("preview.svg")).unwrap()
        };

        let empty = render(&[]);
        assert!(!empty.contains(">ls</tspan>"), "{empty}");
        assert!(!empty.contains("README.txt"), "{empty}");
        assert!(empty.contains(r#"<text x="46" y="148">"#), "{empty}");

        let listed = render(&["notes.md".to_owned()]);
        assert!(listed.contains(">ls</tspan>"), "{listed}");
        assert!(listed.contains(">notes.md</text>"), "{listed}");
        assert!(listed.contains(r#"<text x="46" y="218">"#), "{listed}");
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

    #[test]
    fn snippet_uses_out_dir_preview_path_and_escapes_url_attributes_and_parens() {
        assert_eq!(default_preview_rel(Path::new("dist")), "./dist/preview.svg");
        assert_eq!(
            default_preview_rel(Path::new("./public/demo")),
            "./public/demo/preview.svg"
        );
        assert_eq!(default_preview_rel(Path::new(".")), "./preview.svg");

        let dir = tempfile::tempdir().unwrap();
        let custom_out = dir.path().join("public-site");
        fs::create_dir_all(&custom_out).unwrap();
        generate_preview_and_snippet(
            &PreviewConfig {
                title: "demo",
                description: "desc",
                command: "demo",
                demo_url: None,
                sample_files: &[],
                disk_format: BuiltDiskFormat::Tar,
                include_coi: false,
            },
            &custom_out,
        )
        .unwrap();
        let snippet_default = fs::read_to_string(custom_out.join("README-SNIPPET.md")).unwrap();
        assert!(
            snippet_default.contains("./public-site/preview.svg"),
            "{snippet_default}"
        );
        assert!(
            !snippet_default.contains("./dist/preview.svg"),
            "{snippet_default}"
        );

        generate_preview_and_snippet(
            &PreviewConfig {
                title: "demo",
                description: "desc",
                command: "demo",
                demo_url: Some("https://example.com/demo(v1)?a=1&b=\"2\""),
                sample_files: &[],
                disk_format: BuiltDiskFormat::Tar,
                include_coi: false,
            },
            &custom_out,
        )
        .unwrap();
        let snippet_escaped = fs::read_to_string(custom_out.join("README-SNIPPET.md")).unwrap();
        assert!(
            snippet_escaped.contains("https://example.com/demo%28v1%29?a=1&b=\"2\""),
            "{snippet_escaped}"
        );
        assert!(
            snippet_escaped
                .contains(r#"href="https://example.com/demo(v1)?a=1&amp;b=&quot;2&quot;""#),
            "{snippet_escaped}"
        );
    }
}

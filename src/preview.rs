use anyhow::{Context, Result};
use std::fs;
use std::path::Path;

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

pub struct PreviewConfig<'a> {
    pub title: &'a str,
    pub description: &'a str,
    pub command: &'a str,
    pub demo_url: Option<&'a str>,
    pub sample_files: &'a [String],
}

pub fn generate_preview_and_snippet(cfg: &PreviewConfig<'_>, out_dir: &Path) -> Result<()> {
    let title = xml_escape(cfg.title);
    let desc = xml_escape(if cfg.description.is_empty() {
        "Interactive Linux terminal demo running directly in your browser"
    } else {
        cfg.description
    });
    let cmd = xml_escape(cfg.command);

    let files_line = if cfg.sample_files.is_empty() {
        "README.txt  (ready in /demo/work)".to_string()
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
        xml_escape(&s)
    };

    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="880" height="460" viewBox="0 0 880 460" role="img" aria-label="{title} live browser terminal demo">
  <defs>
    <linearGradient id="bg-grad" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="#0d1117"/>
      <stop offset="100%" stop-color="#161b22"/>
    </linearGradient>
    <linearGradient id="play-grad" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="#2ea043"/>
      <stop offset="100%" stop-color="#238636"/>
    </linearGradient>
    <filter id="shadow" x="-10%" y="-10%" width="120%" height="120%">
      <feDropShadow dx="0" dy="10" stdDeviation="16" flood-color="#000000" flood-opacity="0.5"/>
    </filter>
  </defs>

  <!-- Outer card -->
  <rect x="8" y="8" width="864" height="444" rx="14" fill="url(#bg-grad)" stroke="#30363d" stroke-width="1.5"/>

  <!-- Window top bar -->
  <rect x="8" y="8" width="864" height="44" rx="14" fill="#1c2128"/>
  <rect x="8" y="38" width="864" height="14" fill="#1c2128"/>
  <line x1="8" y1="52" x2="872" y2="52" stroke="#30363d" stroke-width="1"/>

  <!-- Traffic light dots -->
  <circle cx="34" cy="30" r="6" fill="#ff5f56"/>
  <circle cx="54" cy="30" r="6" fill="#ffbd2e"/>
  <circle cx="74" cy="30" r="6" fill="#27c93f"/>

  <!-- Window title -->
  <text x="440" y="35" text-anchor="middle" fill="#e6edf3" font-family="-apple-system, BlinkMacSystemFont, 'Segoe UI', Helvetica, Arial, sans-serif" font-size="14" font-weight="600">{title} — Interactive Browser Demo</text>

  <!-- Badge pill top right -->
  <rect x="676" y="18" width="180" height="24" rx="12" fill="#21262d" stroke="#30363d" stroke-width="1"/>
  <circle cx="692" cy="30" r="4" fill="#3fb950"/>
  <text x="703" y="34" fill="#8b949e" font-family="ui-monospace, SFMono-Regular, Menlo, Consolas, monospace" font-size="11">Linux 7.x · WebAssembly</text>

  <!-- Terminal body background -->
  <rect x="24" y="68" width="832" height="330" rx="8" fill="#0b0f14" stroke="#21262d" stroke-width="1"/>

  <!-- Simulated terminal text -->
  <g font-family="ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace" font-size="14">
    <text x="44" y="102" fill="#6e7681"># {desc}</text>
    <text x="44" y="132">
      <tspan fill="#58a6ff">/demo/work</tspan>
      <tspan fill="#8b949e"> $ </tspan>
      <tspan fill="#e6edf3">ls</tspan>
    </text>
    <text x="44" y="158" fill="#79c0ff">{files_line}</text>
    <text x="44" y="194">
      <tspan fill="#58a6ff">/demo/work</tspan>
      <tspan fill="#8b949e"> $ </tspan>
      <tspan fill="#56d364" font-weight="600">{cmd}</tspan>
      <tspan fill="#58a6ff"> █</tspan>
    </text>
    <text x="44" y="360" fill="#6e7681" font-size="12">Real PTY · fork/exec · Ctrl-C · Resize · Runs 100% client-side (0 server cost)</text>
  </g>

  <!-- Centered Play overlay button -->
  <g filter="url(#shadow)">
    <rect x="255" y="218" width="370" height="84" rx="42" fill="#0d1117" fill-opacity="0.88" stroke="#3fb950" stroke-width="2"/>
    <circle cx="303" cy="260" r="26" fill="url(#play-grad)"/>
    <polygon points="296,247 296,273 317,260" fill="#ffffff"/>
    <text x="344" y="255" fill="#ffffff" font-family="-apple-system, BlinkMacSystemFont, 'Segoe UI', Helvetica, Arial, sans-serif" font-size="17" font-weight="700">Try Live in Browser</text>
    <text x="344" y="276" fill="#8b949e" font-family="-apple-system, BlinkMacSystemFont, 'Segoe UI', Helvetica, Arial, sans-serif" font-size="12">Click to launch real Linux terminal</text>
  </g>

  <!-- Bottom caption -->
  <text x="26" y="426" fill="#8b949e" font-family="-apple-system, BlinkMacSystemFont, 'Segoe UI', Helvetica, Arial, sans-serif" font-size="12">Powered by unkernel (Linux on WebAssembly) · Packaged with cli2web</text>
  <text x="854" y="426" text-anchor="end" fill="#58a6ff" font-family="ui-monospace, SFMono-Regular, Menlo, Consolas, monospace" font-size="12">$ {cmd}</text>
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

    let snippet = format!(
        r#"# GitHub README Snippet

Paste this single line into your project's `README.md`:

```markdown
[![Try {title} live in your browser]({preview_rel})]({demo_url})
```

Or with a compact badge + centered preview card:

```html
<p align="center">
  <a href="{demo_url}">
    <img src="{preview_rel}" alt="Try {title} live in your browser" width="720" />
  </a>
  <br />
  <a href="{demo_url}"><strong>▶ Launch Interactive Browser Demo</strong></a>
  · Powered by <a href="https://github.com/pithings/unkernel">unkernel</a> (Linux on WebAssembly)
</p>
```

## Deploy to GitHub Pages

Upload the contents of this output directory to your `gh-pages` branch (or `docs/` folder), then enable GitHub Pages in **Settings → Pages**.
No backend server is required; `demo.ext4` is fetched lazily with HTTP Range requests and `coi-serviceworker.min.js` enables cross-origin isolation automatically.
"#,
        title = cfg.title,
        preview_rel = preview_rel,
        demo_url = demo_url,
    );

    fs::write(out_dir.join("README-SNIPPET.md"), snippet).context("write README-SNIPPET.md")?;
    Ok(())
}

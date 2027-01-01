//! The user guide ships inside the program: it is written out as a small web
//! page (with its screenshots) and opened in the browser, so it works offline
//! and without a GitHub account.

use pulldown_cmark::{CowStr, Event, Options, Parser, Tag, TagEnd};
use std::path::PathBuf;

const GUIDE_MD: &str = include_str!("../docs/GUIDE.md");

const IMAGES: &[(&str, &[u8])] = &[
    ("01-columns.png", include_bytes!("../docs/img/01-columns.png")),
    ("02-details.png", include_bytes!("../docs/img/02-details.png")),
    ("03-split.png", include_bytes!("../docs/img/03-split.png")),
    ("04-filter.png", include_bytes!("../docs/img/04-filter.png")),
    ("06-quicklook.png", include_bytes!("../docs/img/06-quicklook.png")),
    ("07-menu.png", include_bytes!("../docs/img/07-menu.png")),
    ("08-settings.png", include_bytes!("../docs/img/08-settings.png")),
    ("09-global.png", include_bytes!("../docs/img/09-global.png")),
    ("10-palette.png", include_bytes!("../docs/img/10-palette.png")),
    ("11-sidebar.png", include_bytes!("../docs/img/11-sidebar.png")),
    ("12-batch-rename.png", include_bytes!("../docs/img/12-batch-rename.png")),
    ("13-operations.png", include_bytes!("../docs/img/13-operations.png")),
    ("14-selection.png", include_bytes!("../docs/img/14-selection.png")),
    ("15-search-tab.png", include_bytes!("../docs/img/15-search-tab.png")),
    ("16-address-bar.png", include_bytes!("../docs/img/16-address-bar.png")),
    ("17-edges.png", include_bytes!("../docs/img/17-edges.png")),
    ("18-terminal.png", include_bytes!("../docs/img/18-terminal.png")),
    ("19-info.png", include_bytes!("../docs/img/19-info.png")),
    ("20-starred.png", include_bytes!("../docs/img/20-starred.png")),
    ("21-git.png", include_bytes!("../docs/img/21-git.png")),
    ("22-thumbnails.png", include_bytes!("../docs/img/22-thumbnails.png")),
    ("23-sort-menu.png", include_bytes!("../docs/img/23-sort-menu.png")),
    ("24-settings-general.png", include_bytes!("../docs/img/24-settings-general.png")),
    ("25-top-bar.png", include_bytes!("../docs/img/25-top-bar.png")),
    ("26-big-rows.png", include_bytes!("../docs/img/26-big-rows.png")),
    ("27-omnibox.png", include_bytes!("../docs/img/27-omnibox.png")),
    ("28-folder-rules.png", include_bytes!("../docs/img/28-folder-rules.png")),
    ("29-sort-preview.png", include_bytes!("../docs/img/29-sort-preview.png")),
    ("30-nearby.png", include_bytes!("../docs/img/30-nearby.png")),
    ("31-nearby-question.png", include_bytes!("../docs/img/31-nearby-question.png")),
    ("32-drives.png", include_bytes!("../docs/img/32-drives.png")),
    ("33-cleanup.png", include_bytes!("../docs/img/33-cleanup.png")),
    ("34-disk-health.png", include_bytes!("../docs/img/34-disk-health.png")),
    ("35-bin.png", include_bytes!("../docs/img/35-bin.png")),
    ("36-drive-map.png", include_bytes!("../docs/img/36-drive-map.png")),
    ("37-compare.png", include_bytes!("../docs/img/37-compare.png")),
];

/// GitHub-style anchor: lower case, spaces to dashes, punctuation dropped.
fn slug(text: &str) -> String {
    text.trim()
        .to_lowercase()
        .chars()
        .filter_map(|c| match c {
            ' ' => Some('-'),
            c if c.is_alphanumeric() || c == '-' || c == '_' => Some(c),
            _ => None,
        })
        .collect()
}

pub fn to_html(md: &str) -> String {
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH;
    let mut events: Vec<Event> = Parser::new_ext(md, opts).collect();
    // Give headings ids so the contents links work.
    let mut i = 0;
    while i < events.len() {
        if let Event::Start(Tag::Heading { .. }) = &events[i] {
            let mut text = String::new();
            let mut j = i + 1;
            while j < events.len() && !matches!(events[j], Event::End(TagEnd::Heading(_))) {
                if let Event::Text(t) | Event::Code(t) = &events[j] {
                    text.push_str(t);
                }
                j += 1;
            }
            if let Event::Start(Tag::Heading { id, .. }) = &mut events[i] {
                *id = Some(CowStr::from(slug(&text)));
            }
            i = j;
        }
        i += 1;
    }
    let mut body = String::new();
    pulldown_cmark::html::push_html(&mut body, events.into_iter());
    format!(
        r#"<!DOCTYPE html>
<html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>CircleBack user guide</title>
<style>
:root {{ color-scheme: light dark; --bg:#fff; --fg:#1f2328; --muted:#59636e; --line:#d1d9e0; --code:#f6f8fa; --accent:#0f8f7e; }}
@media (prefers-color-scheme: dark) {{ :root {{ --bg:#16181c; --fg:#e6e8eb; --muted:#9aa3ad; --line:#2e333a; --code:#22262c; --accent:#3cc8b4; }} }}
body {{ margin:0; background:var(--bg); color:var(--fg); font:16px/1.6 "Segoe UI", system-ui, sans-serif; }}
main {{ max-width:880px; margin:0 auto; padding:32px 24px 80px; }}
h1,h2,h3 {{ line-height:1.25; margin-top:1.8em; }}
h1 {{ margin-top:0; }} h2 {{ border-bottom:1px solid var(--line); padding-bottom:.3em; }}
a {{ color:var(--accent); }}
img {{ max-width:100%; border:1px solid var(--line); border-radius:8px; margin:8px 0; }}
code {{ background:var(--code); padding:.1em .35em; border-radius:4px; font-size:90%; }}
table {{ border-collapse:collapse; margin:12px 0; }}
th,td {{ border:1px solid var(--line); padding:6px 12px; text-align:left; vertical-align:top; }}
th {{ background:var(--code); }}
hr {{ border:0; border-top:1px solid var(--line); margin:24px 0; }}
</style></head><body><main>
{body}
<hr><p style="color:var(--muted)">CircleBack {version}</p>
</main></body></html>"#,
        version = env!("CARGO_PKG_VERSION")
    )
}

/// Write the guide to the temp folder and open it in the browser.
pub fn open() -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join(format!("circleback-guide-{}", env!("CARGO_PKG_VERSION")));
    std::fs::create_dir_all(dir.join("img")).map_err(|e| e.to_string())?;
    for (name, bytes) in IMAGES {
        let p = dir.join("img").join(name);
        if std::fs::metadata(&p).map(|m| m.len() as usize).ok() != Some(bytes.len()) {
            std::fs::write(&p, bytes).map_err(|e| e.to_string())?;
        }
    }
    let index = dir.join("index.html");
    std::fs::write(&index, to_html(GUIDE_MD)).map_err(|e| e.to_string())?;
    open::that_detached(&index).map_err(|e| e.to_string())?;
    Ok(index)
}

#[cfg(test)]
mod tests {
    #[test]
    fn anchors_and_images() {
        let html = super::to_html(super::GUIDE_MD);
        assert!(html.contains(r#"<h2 id="2b-the-command-palette-ctrlk">"#), "palette anchor");
        assert!(html.contains(r#"<h3 id="undo-ctrlz">"#));
        assert!(html.contains(r##"href="#undo-ctrlz""##));
        // Every image the guide uses is bundled.
        for part in html.split(r#"src="img/"#).skip(1) {
            let name = &part[..part.find('"').unwrap()];
            assert!(super::IMAGES.iter().any(|(n, _)| *n == name), "missing {name}");
        }
    }
}

#[cfg(test)]
#[test]
fn write_for_screenshot() {
    if let Ok(d) = std::env::var("GUIDE_OUT") {
        let d = std::path::Path::new(&d);
        std::fs::create_dir_all(d.join("img")).unwrap();
        for (n, b) in IMAGES {
            std::fs::write(d.join("img").join(n), b).unwrap();
        }
        std::fs::write(d.join("index.html"), to_html(GUIDE_MD)).unwrap();
    }
}

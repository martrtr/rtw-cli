//! Offline preview with no executable content, external URLs or author CSS.
use crate::catalog::Catalog;
use anyhow::Result;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{fmt::Write as _, fs, io::Write, path::Path};

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn render(catalog: &Catalog, dir: &Path, out: &Path) -> Result<()> {
    let mut html = String::from(include_str!("preview.html"));
    for row in &catalog.items {
        let mut visual = String::new();
        let mut avatar = String::new();
        if let Some(icon) = &row.avatar {
            let (ext, bytes) = icon.image.media(dir, true)?;
            let rendering = if icon.pixelated { "pixelated" } else { "auto" };
            write!(
                avatar,
                r#"<img class="avatar" style="image-rendering:{rendering}" src="data:image/{ext};base64,{}" alt="">"#,
                STANDARD.encode(bytes)
            )?;
        }
        for picture in &row.previews {
            let (ext, bytes) = picture.media(dir, false)?;
            let data = STANDARD.encode(bytes);
            if matches!(ext, "webm" | "mp4") {
                write!(
                    visual,
                    r#"<video controls playsinline preload="none" src="data:video/{ext};base64,{data}"></video>"#
                )?;
            } else {
                write!(
                    visual,
                    r#"<img src="data:image/{ext};base64,{data}" alt="{}">"#,
                    escape(&row.card.name)
                )?;
            }
        }
        if let Some(theme) = &row.palette {
            let color = |name: &str, default: &str| {
                theme
                    .palette
                    .get(name)
                    .cloned()
                    .unwrap_or_else(|| default.to_string())
            };
            let light = theme.mode == "light";
            write!(
                visual,
                r#"<div class="sample" style="background:{};color:{}"><b style="color:{}">✦</b><strong>The Glass Observatory</strong><div style="background:{}">The tide rises under a midnight sky.</div><span style="background:{};color:{}">Continue →</span></div>"#,
                color("background", if light { "white" } else { "black" }),
                color("text", if light { "black" } else { "white" }),
                color("accent", "#c9a6db"),
                color("surface", if light { "#eee" } else { "#181818" }),
                color("accent", "#c9a6db"),
                color("on-accent", if light { "white" } else { "black" })
            )?;
        }
        write!(
            html,
            r#"<article>{visual}<section><small>{} · {}</small><h2>{avatar}{} <em>v{}</em></h2><p>{}</p>"#,
            escape(&row.id),
            escape(&row.content),
            escape(&row.card.name),
            row.card.version,
            escape(&row.card.summary)
        )?;
        for tag in &row.card.tags {
            write!(html, "<em>{}</em> ", escape(tag))?;
        }
        write!(
            html,
            "<details><summary>Package details</summary><p>{} · {} bytes · {}</p><code>{}</code>",
            escape(&row.card.license),
            row.file.bytes,
            escape(&row.platform),
            row.file.digest
        )?;
        for c in &row.components {
            write!(
                html,
                "<h3>{}</h3><code>{}</code><pre>{}</pre>",
                escape(c.id.as_str()),
                escape(c.target.as_str()),
                escape(&serde_json::to_string_pretty(&c.permissions)?)
            )?;
        }
        for change in &row.card.changes {
            write!(html, "<p>{}</p>", escape(change))?
        }
        html.push_str("</details></section></article>");
    }
    html.push_str("</main></body></html>");
    fs::File::create_new(out)?.write_all(html.as_bytes())?;
    Ok(())
}

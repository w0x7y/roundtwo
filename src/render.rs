use crate::model::Board;

pub const TITLE_PLACEHOLDER: &str = "__REVIEWBOARD_TITLE__";
pub const DATA_PLACEHOLDER: &str = "__REVIEWBOARD_DATA__";
pub const TEMPLATE: &str = include_str!("template.html");

pub fn render_board(board: &Board) -> Result<String, String> {
    render_with_template(TEMPLATE, board)
}

pub fn render_with_template(template: &str, board: &Board) -> Result<String, String> {
    if !template.contains(TITLE_PLACEHOLDER) {
        return Err(format!("Template is missing {TITLE_PLACEHOLDER}"));
    }
    if !template.contains(DATA_PLACEHOLDER) {
        return Err(format!("Template is missing {DATA_PLACEHOLDER}"));
    }

    let safe_title = escape_html(&board.title);
    let raw_json = serde_json::to_string(board)
        .map_err(|e| format!("Failed to serialize board data: {e}"))?;
    let safe_json = escape_json_for_script(&raw_json);

    Ok(template
        .replace(TITLE_PLACEHOLDER, &safe_title)
        .replace(DATA_PLACEHOLDER, &safe_json))
}

pub fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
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

pub fn escape_json_for_script(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    for ch in json.chars() {
        match ch {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Item, ItemKind, MediaRef, Section};
    use std::collections::BTreeMap;

    #[test]
    fn escapes_script_breakouts_and_html_title() {
        let board = Board {
            id: "test-12345678".to_string(),
            title: "HUD <script> & \"quotes\"".to_string(),
            summary: Some("</script><img src=x onerror=alert(1)>".to_string()),
            generated_at: "2026-12-25T18:00:00Z".to_string(),
            source_dir: "/tmp/demo".to_string(),
            sections: vec![Section {
                id: "s1".to_string(),
                title: None,
                description: None,
                items: vec![Item {
                    id: "i1".to_string(),
                    title: "Frame 1".to_string(),
                    kind: ItemKind::Image,
                    before: None,
                    after: None,
                    media: Some(MediaRef {
                        src: "frame.png".to_string(),
                        path: "frame.png".to_string(),
                        label: None,
                    }),
                    note: Some("Line\u{2028}sep".to_string()),
                    meta: BTreeMap::new(),
                }],
            }],
        };

        let tpl = "<title>__REVIEWBOARD_TITLE__</title><script>const BOARD = __REVIEWBOARD_DATA__;</script>";
        let html = render_with_template(tpl, &board).unwrap();

        assert!(html.contains("<title>HUD &lt;script&gt; &amp; &quot;quotes&quot;</title>"));
        assert!(!html.contains("</script><img"));
        assert!(html.contains("\\u003c/script\\u003e"));
        assert!(html.contains("\\u2028"));

        // Verify the embedded JSON still parses back to the exact Board.
        let start = html.find("const BOARD = ").unwrap() + "const BOARD = ".len();
        let end = html[start..].find(";</script>").unwrap() + start;
        let parsed: Board = serde_json::from_str(&html[start..end]).unwrap();
        assert_eq!(parsed, board);
    }

    #[test]
    fn errors_when_placeholder_missing() {
        let board = Board {
            id: "id".to_string(),
            title: "Title".to_string(),
            summary: None,
            generated_at: "2026-12-25T18:00:00Z".to_string(),
            source_dir: "/tmp".to_string(),
            sections: vec![],
        };
        assert!(render_with_template("<title>__REVIEWBOARD_TITLE__</title>", &board).is_err());
        assert!(render_with_template("<script>__REVIEWBOARD_DATA__</script>", &board).is_err());
    }

    #[test]
    fn embedded_template_renders_without_leftover_placeholders() {
        let board = Board {
            id: "embedded-12345678".to_string(),
            title: "Smoke Check".to_string(),
            summary: None,
            generated_at: "2026-12-25T18:00:00Z".to_string(),
            source_dir: "/tmp/smoke".to_string(),
            sections: vec![],
        };
        let html = render_board(&board).unwrap();
        assert!(!html.contains(TITLE_PLACEHOLDER));
        assert!(!html.contains(DATA_PLACEHOLDER));
        assert!(html.contains("<title>Smoke Check</title>"));
    }
}

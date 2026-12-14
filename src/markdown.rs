use maud::{PreEscaped, html};
use pulldown_cmark::{
    BlockQuoteKind, CodeBlockKind, Event, Options, Parser, Tag, TagEnd, html::push_html,
};

pub fn render_note(source: &str) -> PreEscaped<String> {
    let mut html = String::new();
    let events = Parser::new(source).filter_map(|event| match event {
        Event::Html(text) | Event::InlineHtml(text) => Some(Event::Text(text)),
        Event::Start(Tag::Link { .. } | Tag::Image { .. })
        | Event::End(TagEnd::Link | TagEnd::Image) => None,
        Event::SoftBreak => Some(Event::HardBreak),
        _ => Some(event),
    });
    push_html(&mut html, events);
    PreEscaped(html)
}

pub fn render(source: &str) -> (PreEscaped<String>, bool) {
    let mut diagrams = false;
    let mut html = String::new();
    let mut labeled_code = false;
    let mut blocked_images = 0;
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_GFM;
    let events = Parser::new_ext(source, options)
        .flat_map(|event| match event {
            Event::Start(Tag::Image { ref dest_url, .. }) if blocked_images > 0 || !dest_url.starts_with("data:") => {
                blocked_images += 1;
                [None, None]
            }
            Event::End(TagEnd::Image) if blocked_images > 0 => {
                blocked_images -= 1;
                [None, None]
            }
            _ if blocked_images > 0 && !matches!(event, Event::Text(_)) => [None, None],
            Event::Html(text) | Event::InlineHtml(text) => [Some(Event::Text(text)), None],
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                id,
            }) if !dest_url.starts_with('#') && !crate::store::http_url(&dest_url) => [
                Some(Event::Start(Tag::Link {
                    link_type,
                    dest_url: "#".into(),
                    title,
                    id,
                })),
                None,
            ],
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(ref info))) => {
                match info.split_whitespace().next() {
                    Some("mermaid") => {
                        diagrams = true;
                        [Some(event), None]
                    }
                    Some(language) => {
                        labeled_code = true;
                        let caption = html! { figcaption { (language) } };
                        [
                            Some(Event::Html(format!("<figure class=\"markdown-code\">{}", caption.into_string()).into())),
                            Some(event),
                        ]
                    }
                    None => [Some(event), None],
                }
            }
            Event::End(TagEnd::CodeBlock) if labeled_code => {
                labeled_code = false;
                [Some(event), Some(Event::Html("</figure>\n".into()))]
            }
            Event::Start(Tag::BlockQuote(Some(kind))) => {
                let label = match kind {
                    BlockQuoteKind::Note => "Note",
                    BlockQuoteKind::Tip => "Tip",
                    BlockQuoteKind::Important => "Important",
                    BlockQuoteKind::Warning => "Warning",
                    BlockQuoteKind::Caution => "Caution",
                };
                let label = html! { p.markdown-callout-label { (label) } };
                [Some(event), Some(Event::Html(label.into_string().into()))]
            }
            Event::Start(Tag::Table(_)) => [
                Some(Event::Html(
                    r#"<div class="markdown-table" role="region" aria-label="Markdown table" tabindex="0">"#.into(),
                )),
                Some(event),
            ],
            Event::End(TagEnd::Table) => [Some(event), Some(Event::Html("</div>\n".into()))],
            _ => [Some(event), None],
        })
        .flatten();
    push_html(&mut html, events);
    (PreEscaped(html), diagrams)
}

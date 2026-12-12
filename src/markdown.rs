use maud::PreEscaped;
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd, html::push_html};

pub fn render_finding(source: &str) -> PreEscaped<String> {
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
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let events = Parser::new_ext(source, options).map(|event| match event {
        Event::Html(text) | Event::InlineHtml(text) => Event::Text(text),
        Event::Start(Tag::Link {
            link_type,
            dest_url,
            title,
            id,
        }) if !dest_url.starts_with('#') && !crate::store::http_url(&dest_url) => {
            Event::Start(Tag::Link {
                link_type,
                dest_url: "#".into(),
                title,
                id,
            })
        }
        Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(ref info))) => {
            diagrams |= info.split_whitespace().next() == Some("mermaid");
            event
        }
        _ => event,
    });
    push_html(&mut html, events);
    (PreEscaped(html), diagrams)
}

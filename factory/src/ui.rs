use maud::{Markup, html};

pub(crate) fn app_header(context: &str, trailing: Markup) -> Markup {
    html! {
        header.app-header {
            a.app-brand href="/" aria-label="Software Factory — Command Room" {
                span aria-hidden="true" { "SF" } "Software Factory"
            }
            @if !context.is_empty() { h1.app-context { (context) } }
            div.app-trailing { (trailing) }
        }
    }
}

pub(crate) fn action_bar(label: &str, content: Markup) -> Markup {
    html! {
        section.action-bar aria-label=(label) {
            p.action-bar-label { (label) }
            div.action-bar-controls { (content) }
        }
    }
}

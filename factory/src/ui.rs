use maud::{Markup, html};

pub(crate) fn app_header(context: Option<&str>, trailing: Markup) -> Markup {
    html! {
        header.app-header {
            a.app-brand href="/" aria-label="Software Factory home" {
                span.app-mark aria-hidden="true" { "SF" }
                span.app-wordmark { "Software Factory" }
            }
            nav.app-nav aria-label="Workspace" {
                a href="/" aria-current=[context.is_none().then_some("page")] { "Command Room" }
                @if let Some(context) = context {
                    span.app-nav-divider aria-hidden="true" { "/" }
                    span.app-current aria-current="page" { (context) }
                }
            }
            div.app-trailing { (trailing) }
        }
    }
}

pub(crate) fn action_bar(label: &str, description: &str, controls: Option<Markup>) -> Markup {
    html! {
        section.action-bar aria-label=(label) {
            div.action-bar-context {
                @if controls.is_some() {
                    span.action-bar-icon aria-hidden="true" {
                        svg viewBox="0 0 24 24" {
                            path d="M8 4h8m-8 0H6v16h12V4h-2m-8 0V2h8v2m-8 9 2.5 2.5L16 10" {}
                        }
                    }
                }
                div {
                    p.action-bar-label { (label) }
                    p.action-bar-description { (description) }
                }
            }
            @if let Some(controls) = controls { div.action-bar-controls { (controls) } }
        }
    }
}

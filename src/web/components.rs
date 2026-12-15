use maud::{Markup, Render, html};

pub(crate) fn card(
    class: Option<&str>,
    labelled_by: Option<&str>,
    heading: Markup,
    body: Markup,
) -> Markup {
    html! {
        section class={ "card" @if let Some(class) = class { " " (class) } } aria-labelledby=[labelled_by] {
            header { (heading) }
            (body)
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ButtonStyle {
    Primary,
    Outline,
    CompactOutline,
    Destructive,
}

impl ButtonStyle {
    fn variant(self) -> Option<&'static str> {
        match self {
            Self::Primary => None,
            Self::Outline | Self::CompactOutline => Some("outline"),
            Self::Destructive => Some("destructive"),
        }
    }

    fn size(self) -> Option<&'static str> {
        matches!(self, Self::CompactOutline).then_some("sm")
    }
}

pub(crate) fn submit_button(
    label: impl Render,
    style: ButtonStyle,
    action: Option<&str>,
    disabled: bool,
) -> Markup {
    html! {
        button.btn type="submit" formaction=[action] data-variant=[style.variant()] data-size=[style.size()] disabled[disabled] { (label) }
    }
}

pub(crate) fn button_link(label: impl Render, href: &str, class: Option<&str>) -> Markup {
    let style = ButtonStyle::CompactOutline;
    html! {
        a class={ "btn" @if let Some(class) = class { " " (class) } } data-variant=[style.variant()] data-size=[style.size()] href=(href) { (label) }
    }
}

pub(super) fn badge(label: impl Render, variant: &str, state: Option<&str>) -> Markup {
    html! { span.badge data-state=[state] data-variant=(variant) { (label) } }
}

pub(crate) fn status_pill(state: &str, label: &str) -> Markup {
    html! { span.status-pill data-state=(state) { (label) } }
}

pub(super) fn review_notice(
    title: &str,
    description: Option<&str>,
    action: Option<(&str, &str)>,
) -> Markup {
    html! {
        aside.review-notice aria-label=(title) {
            div {
                h2 { (title) }
                @if let Some(description) = description { p { (description) } }
            }
            @if let Some((url, label)) = action {
                form method="get" action=(url) {
                    (submit_button(label, ButtonStyle::CompactOutline, None, false))
                }
            }
        }
    }
}

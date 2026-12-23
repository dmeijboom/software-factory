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

pub(crate) fn pull_request_link(url: Option<&str>) -> Markup {
    html! {
        @if let Some(url) = url.filter(|url| crate::adoption::pull(url).is_some()) {
            a.pull-request-link href=(url) { "PR on GitHub" }
        }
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

pub(super) fn follow_ups(items: &[crate::follow_ups::FollowUp]) -> Markup {
    use crate::workflow::Stage;

    html! {
        @if !items.is_empty() {
            details.review-details.revision-details {
                summary { "Follow-ups (" (items.len()) ")" }
                div { dl.run-facts {
                    @for item in items {
                        @let key = item.ticket_key.as_deref().unwrap_or(&item.follow_up_ticket_id);
                        @let stage = match item.stage {
                            Stage::Plan => "Planning",
                            Stage::ApprovePlan => "Plan approval",
                            Stage::Implement => "Implementation",
                            Stage::AgentReview => "Agent review",
                            Stage::ApproveRevision => "Revision approval",
                        };
                        div {
                            dt { "Deferred during " (stage) }
                            dd {
                                p.review-meta.plan-text {
                                    @if let Some(url) = &item.url { a href=(url) { (key) } }
                                    @else { (key) }
                                }
                                p.plan-text { (item.reason) }
                            }
                        }
                    }
                } }
            }
        }
    }
}

pub(super) fn reviewer_icon() -> Markup {
    html! {
        span.reviewer-icon aria-hidden="true" {
            svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" {
                circle cx="12" cy="8" r="3.5" {} path d="M4.5 20c0-4 3.4-6.5 7.5-6.5s7.5 2.5 7.5 6.5" {}
            }
        }
    }
}

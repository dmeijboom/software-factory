use maud::{Markup, PreEscaped, html};

pub struct Harness<'a> {
    pub name: &'a str,
    pub kind: &'static str,
}

impl Harness<'_> {
    pub fn from_client(client: &str) -> Harness<'_> {
        let normalized = client.to_ascii_lowercase().replace([' ', '_'], "-");
        let (name, kind) = match normalized.as_str() {
            "pi" | "pi.dev" | "pi-coding-agent" | "pi-agent" => ("pi.dev", "pi"),
            "claude-code" | "claude-code-cli" | "claude-code-mcp-client" => {
                ("Claude Code", "claude-code")
            }
            "codex" | "codex-cli" | "codex-mcp-client" => ("Codex CLI", "codex"),
            _ => (client, "generic"),
        };
        Harness { name, kind }
    }

    pub fn icon(&self) -> Markup {
        let svg = match self.kind {
            "pi" => include_str!("assets/harness-pi.svg"),
            "claude-code" => include_str!("assets/harness-claudecode-color.svg"),
            "codex" => include_str!("assets/harness-codex.svg"),
            _ => {
                r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m4 6 6 6-6 6m8 0h8"/></svg>"#
            }
        };
        html! { span.harness-icon data-harness=(self.kind) aria-hidden="true" { (PreEscaped(svg)) } }
    }
}

pub fn resolve<'a>(
    declared: Option<&'a crate::store::ClientIdentity>,
    peer: &'a crate::store::ClientIdentity,
) -> Result<&'a crate::store::ClientIdentity, crate::store::Error> {
    if let Some(harness) = declared {
        if is_plan_review_bridge(&harness.name) {
            return Err(crate::store::Error::Invalid(
                "Use the coding harness identity, not the MCP bridge.",
            ));
        }
        return Ok(harness);
    }
    if Harness::from_client(&peer.name).kind != "generic" {
        return Ok(peer);
    }
    Err(crate::store::Error::Invalid(
        "Pass harness.name and harness.version for the coding harness; the MCP client did not identify a known harness.",
    ))
}

pub fn is_plan_review_bridge(name: &str) -> bool {
    name.eq_ignore_ascii_case("plan-review-stdio")
}

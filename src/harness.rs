use maud::{Markup, PreEscaped, html};

pub struct Harness<'a> {
    pub name: &'a str,
    pub kind: &'static str,
}

impl Harness<'_> {
    pub fn from_client(client: &str) -> Harness<'_> {
        let normalized = client.to_ascii_lowercase().replace([' ', '_'], "-");
        let (name, kind) = match normalized.as_str() {
            "pi" | "pi-coding-agent" | "pi-agent" => ("Pi", "pi"),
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

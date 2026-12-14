# Software Factory development

- This repository does not use tickets. The user's request is the work item. Do not ask for a ticket ID or create, look up, or update Kaneo tickets for work on this repository.
- Build Software Factory directly in this checkout. Do not require a plan submitted through Software Factory or an approval from its MCP server before editing this repository. Use its ticket and review workflows only when explicitly testing or demonstrating those product features.
- After changing code or configuration that affects a local service, check `devenv processes list` in this checkout. If the `devenv.nix` services are running, rebuild as needed, restart only the affected services with `devenv processes restart <name>`, and verify they are ready and responding before wrapping up. Do not start a stopped environment unless asked.

- For review UI changes, follow [design.md](design.md), including its visual verification checklist.

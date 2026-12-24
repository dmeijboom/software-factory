Use the pinned Kaneo scope exactly as provided:

- `ticketId`: `{{ inputs.ticket_id }}`
- `workspaceId`: `{{ inputs.kaneo_workspace_id }}`
- `projectId`: `{{ inputs.kaneo_project_id }}`

If a field is empty, do not call the tool or write the ticket snapshot. On success, require the result's workspace and project to match this scope before accepting it.

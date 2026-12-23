# Separate public and Premium reads

## Summary

Give the Premium dashboard its own authenticated read path. Keep existing public URLs and response shapes. This example covers the read split, not the full rollout of any particular service.

## Design choices

- **Keep public URLs public, even for signed-in readers.** A URL keeps the same visibility and cache behavior regardless of the caller. Varying the same response by session would avoid a new endpoint, but would also require changing the cache contract.
- **Filter reads; don’t classify all topic metadata as secret.** The proposed boundary protects Premium-only topics in public read responses. Extending it to titles and links in notification emails would change a separate product behavior. This plan leaves notifications unchanged.
- **Check access before querying Premium content.** Use the existing eligibility policy on the new endpoint. Filtering after fetching would bring restricted data into the request path even for denied callers.

## Context and scope

Public clients rely on existing URLs and pagination. The dashboard can switch to a new endpoint. This plan does not change posting, moderation, or how topics are marked Premium.

## How it works

```mermaid
flowchart TD
  Request[Read request] --> Route{Which endpoint?}
  Route -->|Existing public URL| Public[Query public content only]
  Route -->|New Premium URL| Access{Eligible session?}
  Access -->|Yes| Premium[Query Premium content]
  Access -->|No| Deny[Deny without querying content]
```

Only the new endpoint checks the caller’s Premium eligibility. Switch the dashboard after that endpoint is available.

## Acceptance and verification

| Expected behavior | How to verify |
| --- | --- |
| Existing URLs keep their contract and omit Premium-only topics. | Compare responses for anonymous and eligible sessions using the same fixtures, including pagination and cache headers. |
| Only eligible callers can read Premium content and responses aren’t cached. | Exercise missing, ineligible, and eligible sessions; assert denied requests never call the content query and all Premium responses are `private, no-store`. |
| Notifications stay unchanged. | Compare recipients, subject, and links for the same notification fixtures before and after the change. |

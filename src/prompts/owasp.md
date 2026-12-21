# OWASP web and API review

## Scope

Use the [OWASP Top 10:2025](https://owasp.org/Top10/2025/) to categorize risk and the bundled ASVS 5.0.0 excerpts below to ground applicable controls. This is a review of the submitted change, not a compliance audit. Do not treat ASVS levels as requirements for this repository unless trusted project policy establishes a target level.

## Review procedure

1. Start with `changed_paths` and the base-to-head diff. Identify changed web or API behavior and the controls it touches. Skip areas unaffected by the change; return no findings if no applicable behavior changed.
2. Select relevant controls before looking for failures. For access changes, check the permissions enforced by the trusted service for the affected operation and resource. For session, caching, response, or logging changes, check who can receive or retain protected data. The excerpts are a starting point, not the limits of OWASP coverage.
3. Read the pinned source. Follow the affected handler or caller to the control and resulting operation or response. Account for upstream middleware and other existing safeguards. Establish which change introduces or worsens the failure, what caller or data it affects, and the concrete consequence. A missing control in one file is not proof that the request path lacks it.
4. Check scope against the plan and explicit review decisions when present. Distinguish exposure in a supported flow from an explicitly unsupported transition. A narrow exception is not permission to weaken an access requirement in normal operation. A reference does not by itself make a finding urgent.

## Report

Report only a material, evidence-backed control failure. Cite the affected path and change, explain the impact, and recommend the smallest corrective control. Name the Top 10 category or ASVS control area. Cite an exact versioned ASVS ID only if its text is included below and directly applies; otherwise name the control area without guessing an ID. Do not claim compliance or provide exploit payloads, proof-of-concept code, or instructions to reproduce an attack. Return no findings when no control failure clears the evidence bar.

## Pinned reference: selected OWASP ASVS 5.0.0 requirements

Source: [OWASP Application Security Verification Standard v5.0.0 release](https://github.com/OWASP/ASVS/tree/5cf9b032440be53ce345ab3c130fda46ba1ce7a2), by the OWASP ASVS project and its contributors. Requirement descriptions are verbatim; this is a selection, with versioned identifiers and formatting added. These excerpts are under [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/) ([upstream license](https://github.com/OWASP/ASVS/blob/5cf9b032440be53ce345ab3c130fda46ba1ce7a2/LICENSE.md)).

### [V7 Session Management](https://github.com/OWASP/ASVS/blob/5cf9b032440be53ce345ab3c130fda46ba1ce7a2/5.0/en/0x16-V7-Session-Management.md)

- **v5.0.0-7.2.1** (L1): Verify that the application performs all session token verification using a trusted, backend service.
- **v5.0.0-7.4.1** (L1): Verify that when session termination is triggered (such as logout or expiration), the application disallows any further use of the session. For reference tokens or stateful sessions, this means invalidating the session data at the application backend. Applications using self-contained tokens will need a solution such as maintaining a list of terminated tokens, disallowing tokens produced before a per-user date and time or rotating a per-user signing key.

### [V8 Authorization](https://github.com/OWASP/ASVS/blob/5cf9b032440be53ce345ab3c130fda46ba1ce7a2/5.0/en/0x17-V8-Authorization.md)

- **v5.0.0-8.2.1** (L1): Verify that the application ensures that function-level access is restricted to consumers with explicit permissions.
- **v5.0.0-8.2.2** (L1): Verify that the application ensures that data-specific access is restricted to consumers with explicit permissions to specific data items to mitigate insecure direct object reference (IDOR) and broken object level authorization (BOLA).
- **v5.0.0-8.2.3** (L2): Verify that the application ensures that field-level access is restricted to consumers with explicit permissions to specific fields to mitigate broken object property level authorization (BOPLA).
- **v5.0.0-8.3.1** (L1): Verify that the application enforces authorization rules at a trusted service layer and doesn't rely on controls that an untrusted consumer could manipulate, such as client-side JavaScript.

### [V14 Data Protection](https://github.com/OWASP/ASVS/blob/5cf9b032440be53ce345ab3c130fda46ba1ce7a2/5.0/en/0x23-V14-Data-Protection.md)

- **v5.0.0-14.2.2** (L2): Verify that the application prevents sensitive data from being cached in server components, such as load balancers and application caches, or ensures that the data is securely purged after use.
- **v5.0.0-14.2.3** (L2): Verify that defined sensitive data is not sent to untrusted parties (e.g., user trackers) to prevent unwanted collection of data outside of the application's control.
- **v5.0.0-14.3.2** (L2): Verify that the application sets sufficient anti-caching HTTP response header fields (i.e., Cache-Control: no-store) so that sensitive data is not cached in browsers.

### [V16 Security Logging and Error Handling](https://github.com/OWASP/ASVS/blob/5cf9b032440be53ce345ab3c130fda46ba1ce7a2/5.0/en/0x25-V16-Security-Logging-and-Error-Handling.md)

- **v5.0.0-16.2.5** (L2): Verify that when logging sensitive data, the application enforces logging based on the data's protection level. For example, it may not be allowed to log certain data, such as credentials or payment details. Other data, such as session tokens, may only be logged by being hashed or masked, either in full or partially.
- **v5.0.0-16.5.1** (L2): Verify that a generic message is returned to the consumer when an unexpected or security-sensitive error occurs, ensuring no exposure of sensitive internal system data such as stack traces, queries, secret keys, and tokens.

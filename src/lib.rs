mod adoption;
mod agent_config;
mod attachments;
mod check_worker;
mod checks;
mod comments;
mod directory;
mod factory_cli;
mod follow_ups;
mod git;
mod harness;
mod implementation;
mod markdown;
mod mcp;
mod publication_reports;
mod review_cli;
mod review_issues;
mod revisions;
mod store;
mod web;
mod workflow;

pub use factory_cli::run_factory;
pub use markdown::render as render_plan_markdown;
pub use review_cli::run_standalone;

#[cfg(test)]
mod tests;

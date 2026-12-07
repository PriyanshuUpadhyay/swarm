//! The names that Paperclip's process adapter sets for a run, from
//! @paperclipai/adapter-utils dist/server-utils.js and server dist/adapters/process/execute.js.

pub const API_URL: &str = "PAPERCLIP_API_URL";
pub const API_KEY: &str = "PAPERCLIP_API_KEY";
pub const RUN_ID: &str = "PAPERCLIP_RUN_ID";
pub const AGENT_ID: &str = "PAPERCLIP_AGENT_ID";
pub const COMPANY_ID: &str = "PAPERCLIP_COMPANY_ID";
pub const TASK_ID: &str = "PAPERCLIP_TASK_ID";
pub const WAKE_REASON: &str = "PAPERCLIP_WAKE_REASON";
pub const WAKE_COMMENT_ID: &str = "PAPERCLIP_WAKE_COMMENT_ID";
pub const WAKE_PAYLOAD_JSON: &str = "PAPERCLIP_WAKE_PAYLOAD_JSON";
pub const APPROVAL_ID: &str = "PAPERCLIP_APPROVAL_ID";
pub const APPROVAL_STATUS: &str = "PAPERCLIP_APPROVAL_STATUS";
pub const LINKED_ISSUE_IDS: &str = "PAPERCLIP_LINKED_ISSUE_IDS";
/// The tool gateway: MCP_URL, TOKEN, EXPIRES_AT, CONNECTIONS_SEARCH_URL,
/// CONNECTION_REQUEST_URL, AVAILABLE and GUIDANCE.
pub const RUNTIME_TOOLS_PREFIX: &str = "PAPERCLIP_RUNTIME_TOOLS_";
/// The run's workspace: CWD, SOURCE, STRATEGY, ID, REPO_URL, REPO_REF, BRANCH, WORKTREE_PATH.
pub const WORKSPACE_PREFIX: &str = "PAPERCLIP_WORKSPACE_";

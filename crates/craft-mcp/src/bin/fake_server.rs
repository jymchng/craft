//! `craft-mcp-fake-server`: the scriptable fake MCP server, over stdio.
//! Test support only (feature `testing`). The script is JSON in
//! `CRAFT_MCP_FAKE_SCRIPT`; without it the server offers one `echo` tool.

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let code = match craft_mcp::testing::run_from_env().await {
        Some(code) => code,
        None => craft_mcp::testing::run_stdio(craft_mcp::testing::FakeScript::default()).await,
    };
    std::process::exit(code);
}

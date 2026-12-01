//! `craft init` (direct mode): create the directories and a default
//! configuration file. Idempotent; never overwrites or re-permissions
//! anything that already exists.

use std::io::Write;
use std::path::Path;

use crate::cli::InitArgs;
use crate::context::Ctx;
use crate::error::CliError;
use crate::output::schema::{InitItem, InitOutput};
use crate::output::table::Table;
use crate::ownership;

/// The configuration file written by `craft init`: valid as is (every
/// setting keeps its default) with commented examples of the common ones.
pub const DEFAULT_CONFIG: &str = r#"# craft configuration (user layer).
#
# Every key is optional; an absent key keeps its built-in default.
# Reference: docs/getting-started/configuration.md
# Check this file with:    craft config validate
# See the merged result:   craft config show --provenance

config_version = 1

# [server]
# host = "127.0.0.1"
# port = 8787
# unix_socket = "~/.local/state/craft/run/craft.sock"

# Secrets are never written here. A credential is a reference to an
# environment variable, a file, or an OS keyring entry:
#
# [server.auth]
# mode = "token"
# token = { env = "CRAFT_TOKEN" }

# [agent]
# default_provider = "anthropic"
# default_model = "claude-sonnet"

# [[providers]]
# name = "anthropic"
# kind = "anthropic"
# api_key = { env = "ANTHROPIC_API_KEY" }

# [session]
# default_execution_mode = "background"

# [permissions]
# default_policy = "ask"

# [observability]
# log_level = "info"
# log_to_file = true
"#;

fn create_private_dir(path: &Path) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

fn create_private_file(path: &Path, content: &str) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(content.as_bytes())?;
    file.sync_all()
}

/// Runs `craft init`.
pub fn run(ctx: &mut Ctx, args: &InitArgs) -> Result<(), CliError> {
    let config_file = ctx.user_config_file();
    let log_dir = ctx.paths.log_dir();
    let dirs: [(&str, &Path); 5] = [
        ("config_dir", ctx.paths.config_dir()),
        ("data_dir", ctx.paths.data_dir()),
        ("state_dir", ctx.paths.state_dir()),
        ("log_dir", &log_dir),
        ("runtime_dir", ctx.paths.runtime_dir()),
    ];

    let mut items = Vec::new();
    let mut warnings = Vec::new();
    for (role, path) in dirs {
        let status = if std::fs::symlink_metadata(path).is_ok() {
            if let Err(why) = ownership::check_private_dir(path) {
                warnings.push(format!(
                    "warning: {why}; fix with: chmod 700 {}",
                    path.display()
                ));
            }
            "exists"
        } else if args.dry_run {
            "would_create"
        } else {
            create_private_dir(path).map_err(|e| CliError::io("create", path, &e))?;
            "created"
        };
        items.push(InitItem {
            role: role.to_owned(),
            path: path.display().to_string(),
            status: status.to_owned(),
        });
    }

    let status = if std::fs::symlink_metadata(&config_file).is_ok() {
        "exists"
    } else if args.dry_run {
        "would_create"
    } else {
        if let Some(parent) = config_file.parent() {
            std::fs::create_dir_all(parent).map_err(|e| CliError::io("create", parent, &e))?;
        }
        create_private_file(&config_file, DEFAULT_CONFIG)
            .map_err(|e| CliError::io("write", &config_file, &e))?;
        "created"
    };
    items.push(InitItem {
        role: "config_file".to_owned(),
        path: config_file.display().to_string(),
        status: status.to_owned(),
    });

    for warning in &warnings {
        ctx.out.note(warning);
    }
    let output = InitOutput {
        dry_run: args.dry_run,
        config_file: config_file.display().to_string(),
        items,
    };
    ctx.out.emit("init", &output, |_, out| {
        let mut table = Table::new(&["STATUS", "ROLE", "PATH"]);
        for item in &output.items {
            table.row(vec![
                item.status.clone(),
                item.role.clone(),
                item.path.clone(),
            ]);
        }
        let mut text = table.render(out.color());
        text.push_str("\nnext: craft daemon start\n");
        text
    })
}

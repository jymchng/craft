//! Fixed POSIX `sh` scripts run inside the container.
//!
//! Every script is a **constant**. Variable data (paths, flags, limits) reaches
//! it only as positional parameters (`sh -c SCRIPT sh ARG...`), so no caller
//! data is ever interpolated into shell text. Paths are always absolute
//! (start with `/`), so they cannot be mistaken for options by the utilities.
//!
//! Required in the image: a POSIX `sh` plus `stat`, `head`, `od`, `tr`,
//! `find`, `mktemp`, `mv`, `rm`, `rmdir`, `mkdir`, `dirname`, `chmod`, `cat`
//! (BusyBox provides all of them; verified with `alpine`).
//!
//! Exit codes below 100 are the utilities'; the codes here are the script
//! protocol.

/// Path does not exist.
pub const EXIT_NOT_FOUND: i32 = 44;
/// Wrong kind of entry (not a regular file / not a directory).
pub const EXIT_WRONG_KIND: i32 = 45;
/// File larger than the limit; the size is printed on stderr.
pub const EXIT_TOO_LARGE: i32 = 46;
/// Target is a directory (write).
pub const EXIT_IS_DIR: i32 = 47;
/// Target already exists.
pub const EXIT_EXISTS: i32 = 48;

/// `$1` path, `$2` limit. Prints the file as continuous lowercase hex (so
/// binary contents survive the text channel), at most `limit + 1` bytes.
pub const READ: &str = r#"f=$1; lim=$2
[ -e "$f" ] || exit 44
[ -f "$f" ] || exit 45
sz=$(stat -c %s "$f") || exit 1
if [ "$sz" -gt "$lim" ]; then echo "$sz" >&2; exit 46; fi
head -c "$((lim + 1))" "$f" | od -An -v -tx1 | tr -d ' \n'"#;

/// `$1` path, `$2` create parents (0/1), `$3` overwrite (0/1); contents on
/// stdin. Writes a temporary file in the target directory, then renames it.
/// Prints `created` or `replaced`.
pub const WRITE: &str = r#"f=$1; mp=$2; ow=$3
d=$(dirname "$f")
if [ ! -d "$d" ]; then
  if [ "$mp" = 1 ]; then mkdir -p "$d" || exit 1; else exit 44; fi
fi
if [ -d "$f" ] && [ ! -L "$f" ]; then exit 47; fi
state=created; mode=
if [ -e "$f" ] || [ -L "$f" ]; then
  [ "$ow" = 1 ] || exit 48
  state=replaced; mode=$(stat -c %a "$f" 2>/dev/null)
fi
t=$(mktemp "$d/.craft-tmp.XXXXXX") || exit 1
if cat > "$t" && chmod "${mode:-644}" "$t" && mv -f "$t" "$f"; then
  echo "$state"
else
  rm -f "$t"; exit 1
fi"#;

/// `$1` directory, `$2` recursive (0/1). Prints `kind|size|path` lines
/// (`find` does not follow symlinks).
pub const LIST: &str = r#"d=$1; rec=$2
[ -e "$d" ] || exit 44
[ -d "$d" ] || exit 45
if [ "$rec" = 1 ]; then
  find "$d" -mindepth 1 -exec stat -c '%F|%s|%n' {} +
else
  find "$d" -mindepth 1 -maxdepth 1 -exec stat -c '%F|%s|%n' {} +
fi"#;

/// `$1` path. Prints `kind|size|mtime-epoch|octal-mode` without following a
/// final symlink.
pub const STAT: &str = r#"f=$1
[ -e "$f" ] || [ -L "$f" ] || exit 44
stat -c '%F|%s|%Y|%a' "$f""#;

/// `$1` path, `$2` recursive (0/1). A symlink is removed itself.
pub const REMOVE: &str = r#"f=$1; rec=$2
[ -e "$f" ] || [ -L "$f" ] || exit 44
if [ -d "$f" ] && [ ! -L "$f" ]; then
  if [ "$rec" = 1 ]; then rm -rf "$f"; else rmdir "$f"; fi
else
  rm -f "$f"
fi"#;

/// `$1` path, `$2` recursive (0/1).
pub const MKDIR: &str = r#"f=$1; rec=$2
if [ "$rec" = 1 ]; then mkdir -p "$f"; else
  if [ -e "$f" ] || [ -L "$f" ]; then exit 48; fi
  mkdir "$f"
fi"#;

/// Command wrapper: `$1` pid file, remaining arguments are the command.
/// Records the wrapper's pid (a process-group leader inside the exec session)
/// so a timeout or cancellation can kill the whole group, runs the command as
/// a child (so signals sent to the group reach it), forwards its status and
/// removes the pid file.
pub const EXEC_WRAPPER: &str =
    r#"echo $$ > "$1" 2>/dev/null; p=$1; shift; "$@"; rc=$?; rm -f "$p" 2>/dev/null; exit $rc"#;

/// `$1` pid file, `$2` grace in tenths of a second. Sends `SIGTERM` to the
/// recorded process group, waits for it to disappear, then `SIGKILL`.
pub const KILL_GROUP: &str = r#"p=$(cat "$1" 2>/dev/null) || exit 0
[ -n "$p" ] || exit 0
kill -TERM -"$p" 2>/dev/null
i=0
while kill -0 -"$p" 2>/dev/null && [ "$i" -lt "$2" ]; do sleep 0.1; i=$((i + 1)); done
kill -KILL -"$p" 2>/dev/null
rm -f "$1"
exit 0"#;

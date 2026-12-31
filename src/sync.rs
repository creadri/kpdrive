//! Two-way sync between Drive and a local folder.
//!
//! Proton asks clients to sync from events rather than poll the tree, so a
//! pass only walks the remote tree when the event stream reports a change or
//! the local folder differs from what we last wrote.
//! ponytail: full walk on any change; enumerate events and touch only the
//! affected nodes when the tree gets big enough for the walk to hurt.
//!
//! Rules, in order of who wins:
//! - A file edited on one side only is copied to the other side.
//! - A file edited on both sides keeps *both*: the remote version takes the
//!   name and the local version is moved aside as a "conflict copy", which the
//!   push step then uploads. Nothing is ever silently overwritten or dropped.
//! - A file deleted locally that is unchanged remotely is trashed remotely.
//!   If it changed remotely, the remote version is restored instead.
//! - A file removed remotely is deleted locally only if untouched since we wrote it.

use anyhow::{Context, Result, anyhow};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use proton_crypto::crypto::PGPProviderSync;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use crate::drive::{Drive, Node};
use futures_util::{StreamExt, stream};

/// Folders listed at once during a walk.
const LIST_IN_FLIGHT: usize = 8;
/// Files of one folder uploaded together. Each upload already keeps up to six
/// block PUTs in flight, so this is for many small files, not one big one.
const UPLOAD_IN_FLIGHT: usize = 4;
/// Files of one walk level brought up to date together. Most need nothing,
/// and each download keeps six blocks in flight already, so this stays low.
const DOWNLOAD_IN_FLIGHT: usize = 4;

#[derive(Serialize, Deserialize, Default)]
pub struct State {
    pub root: PathBuf,
    pub event_id: Option<String>,
    /// The Drive volume this folder was synced with. Recorded so that signing
    /// in as somebody else cannot quietly merge two accounts into one folder.
    #[serde(default)]
    pub volume_id: Option<String>,
    /// link id → what we last wrote locally for it.
    pub nodes: BTreeMap<String, Entry>,
    /// The file this state is kept in, which is the account's.
    #[serde(skip)]
    pub file: PathBuf,
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct Entry {
    /// Relative to `State::root`.
    pub path: PathBuf,
    pub is_folder: bool,
    pub revision: Option<String>,
    /// mtime (unix secs) and size we set/observed after writing; used to detect local edits.
    pub mtime: i64,
    pub size: u64,
}

pub const PART_SUFFIX: &str = ".kpdrive-part";

/// Patterns for paths sync should leave alone, in any folder of the sync
/// folder, each applying to its own folder and below. Same syntax as
/// `.gitignore`, matched by the same library, so anchoring, `**`,
/// trailing-slash directory rules and `!` negation all behave as expected.
pub const IGNORE_FILE: &str = ".protonignore";

/// Also honoured, at any depth, each applying to its own folder as git does.
/// Only copies already on disk count, of either file: one that exists only
/// remotely starts applying once it has been downloaded.
pub const GIT_IGNORE_FILE: &str = ".gitignore";

/// What the ignore files say. Absent or unreadable means nothing is ignored.
pub struct Ignores {
    /// Each `.protonignore` found, keyed by the folder holding it, relative to `root`.
    proton: HashMap<PathBuf, Gitignore>,
    /// Each `.gitignore` found, keyed the same way.
    git: HashMap<PathBuf, Gitignore>,
    root: PathBuf,
}

impl Ignores {
    pub fn load(root: &Path) -> Self {
        let mut ignores = Self { proton: HashMap::new(), git: HashMap::new(), root: root.to_owned() };
        // Parents first, so a folder some outer file ignores is never entered,
        // and the ignore files inside it never read, exactly as git does.
        let mut queue = VecDeque::from([PathBuf::new()]);
        while let Some(rel) = queue.pop_front() {
            let dir = root.join(&rel);
            if dir.join(IGNORE_FILE).is_file() {
                ignores.proton.insert(rel.clone(), read_ignore_file(&dir, IGNORE_FILE));
            }
            if dir.join(GIT_IGNORE_FILE).is_file() {
                ignores.git.insert(rel.clone(), read_ignore_file(&dir, GIT_IGNORE_FILE));
            }
            let Ok(items) = fs::read_dir(&dir) else { continue };
            for item in items.filter_map(|e| e.ok()) {
                // Symlinked folders are not synced, so their rules do not matter.
                if !item.file_type().is_ok_and(|t| t.is_dir()) {
                    continue;
                }
                let item_rel = rel.join(item.file_name());
                if !ignores.is_ignored(&item_rel, true) {
                    queue.push_back(item_rel);
                }
            }
        }
        ignores
    }

    /// Whether `rel` (relative to the sync folder) is excluded, either directly
    /// or because one of its parent folders is.
    ///
    /// The `.protonignore` files have the last word: when one matches,
    /// ignoring or with a `!` exception, the `.gitignore` files are not asked.
    /// That way they can keep syncing something a project's `.gitignore`
    /// leaves out of git. Among each kind, the nearest file that matches
    /// decides, so a folder's own file can overrule one further up.
    pub fn is_ignored(&self, rel: &Path, is_dir: bool) -> bool {
        if rel.as_os_str().is_empty() {
            return false;
        }
        if let Some(ignored) = self.proton_verdict(rel, is_dir) {
            return ignored;
        }
        if self.git.is_empty() {
            return false;
        }
        // Outermost folder first: once a folder is ignored, nothing inside it
        // can be brought back, which is also git's rule.
        let mut prefix = PathBuf::new();
        let mut parts = rel.components().peekable();
        while let Some(part) = parts.next() {
            prefix.push(part);
            let last = parts.peek().is_none();
            if self.git_verdict(&prefix, !last || is_dir) {
                return true;
            }
        }
        false
    }

    /// What the `.protonignore` files say about `rel`, or `None` when none of
    /// them has a matching pattern. Each file is asked about `rel` and its
    /// parents together, so as before an exception can reach inside a folder
    /// the same file ignores.
    fn proton_verdict(&self, rel: &Path, is_dir: bool) -> Option<bool> {
        let path = self.root.join(rel);
        rel.ancestors().skip(1).filter_map(|dir| self.proton.get(dir)).find_map(|proton| {
            let m = proton.matched_path_or_any_parents(&path, is_dir);
            (!m.is_none()).then(|| m.is_ignore())
        })
    }

    /// What the `.gitignore` files say about `rel` itself: the nearest one
    /// with a matching pattern decides.
    fn git_verdict(&self, rel: &Path, is_dir: bool) -> bool {
        let path = self.root.join(rel);
        for dir in rel.ancestors().skip(1) {
            if let Some(git) = self.git.get(dir) {
                let m = git.matched(&path, is_dir);
                if !m.is_none() {
                    return m.is_ignore();
                }
            }
        }
        false
    }
}

/// Builds the matcher for `dir/name`. A parse error names the offending line;
/// the rest of the file still applies.
fn read_ignore_file(dir: &Path, name: &str) -> Gitignore {
    let file = dir.join(name);
    let mut builder = GitignoreBuilder::new(dir);
    if let Some(e) = builder.add(&file) {
        if worth_reporting(&e) {
            crate::log::warn(&format!("{}: {e}", file.display()));
        }
    }
    builder.build().unwrap_or_else(|e| {
        crate::log::warn(&format!("{} could not be read ({e}); ignoring nothing", file.display()));
        Gitignore::empty()
    })
}

/// Whether an ignore-file error is worth a log line. Having no ignore file is
/// the normal state, and the error for it arrives wrapped in the path, so the
/// io kind has to be dug out rather than matched on the outer variant.
fn worth_reporting(e: &ignore::Error) -> bool {
    e.io_error().map(|io| io.kind()) != Some(std::io::ErrorKind::NotFound)
}

/// What to do about a destination folder that already holds files.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Occupied {
    /// Sync into it as it stands. Identical files are adopted rather than
    /// duplicated, and anything else is uploaded.
    #[default]
    Merge,
    /// Move it aside and start from an empty folder.
    Rename,
}

impl Occupied {
    /// The wording both front ends offer, so the terminal and the window put
    /// the same choice to the user.
    pub fn label(self) -> &'static str {
        match self {
            Self::Merge => crate::i18n::t("Sync into it and keep what is already there"),
            Self::Rename => crate::i18n::t("Move it aside and start from an empty folder"),
        }
    }
}

/// What to ask before syncing into `root`, or `None` when there is nothing to
/// ask: the folder is empty, absent, or already the one being synced. kpdrive's
/// own files do not count as content, or setting the same folder twice would
/// keep asking.
impl State {
    /// Forgets what was synced, so the next pass re-adopts the folder by
    /// comparing contents. The account goes with it: an untracked folder has
    /// not been claimed by anyone yet.
    pub fn untrack(&mut self) {
        self.nodes.clear();
        self.event_id = None;
        self.volume_id = None;
    }
}

pub fn folder_question(state: &State, root: &Path) -> Option<String> {
    if state.root == root && !state.nodes.is_empty() {
        return None;
    }
    let held = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            name != IGNORE_FILE && !name.starts_with(".kpdrive") && !name.ends_with(PART_SUFFIX)
        })
        .count();
    if held == 0 {
        return None;
    }
    let template = crate::i18n::tn(
        "{folder} already holds {n} item, which syncing will merge with Proton Drive.",
        "{folder} already holds {n} items, which syncing will merge with Proton Drive.",
        held as u64,
    );
    Some(crate::i18n::fill(template, &[("folder", &root.display().to_string()), ("n", &held.to_string())]))
}

/// Renames `root` out of the way so syncing can start from an empty folder.
/// Returns the note to show the user.
pub fn move_aside(root: &Path) -> Result<String> {
    move_aside_inner(root, true)
}

fn move_aside_inner(root: &Path, recreate: bool) -> Result<String> {
    let name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "folder".into());
    let parent = root.parent().unwrap_or(Path::new("."));
    // A second run must not overwrite what the first moved aside.
    let mut aside = parent.join(format!("{name}.before-kpdrive"));
    let mut n = 2;
    while aside.exists() {
        aside = parent.join(format!("{name}.before-kpdrive-{n}"));
        n += 1;
    }
    fs::rename(root, &aside).with_context(|| format!("move {} aside to {}", root.display(), aside.display()))?;
    if recreate {
        fs::create_dir_all(root)?;
    }
    let note = format!("moved {} to {}", root.display(), aside.display());
    crate::log::write("WARN", &note);
    Ok(note)
}

/// Points sync at `new_root`, moving what is already synced when it can.
///
/// Recorded paths are relative to the root, so a plain rename keeps every entry
/// valid. Across filesystems a rename fails, and rather than copying gigabytes
/// this forgets what it knew and lets the next pass fetch into the new place,
/// leaving the old folder untouched for the user to delete.
pub fn set_folder(account: &crate::account::Account, state: &mut State, new_root: PathBuf, occupied: Occupied) -> Result<String> {
    account.check_folder(&new_root)?;
    if let Ok(photos) = account.photos_folder() {
        crate::photos::check_dest(&photos, Some(&new_root))?;
    }
    if let Some(ingest) = account.ingest_folder() {
        crate::ingest::check_folder(&ingest, &[&new_root])?;
    }
    let will_move_old = state.root != new_root
        && !state.root.as_os_str().is_empty()
        && fs::read_dir(&state.root).map(|mut d| d.next().is_some()).unwrap_or(false);
    // Asked for and answered before anything else: when we plan to rename the
    // old sync folder into `new_root`, leave `new_root` absent so rename lands.
    let mut aside = None;
    if occupied == Occupied::Rename && folder_question(state, &new_root).is_some() {
        aside = Some(move_aside_inner(&new_root, !will_move_old)?);
    }
    let old = std::mem::replace(&mut state.root, new_root.clone());
    account.update(|a| a.sync_folder = Some(new_root.clone()))?;

    if old == new_root || old.as_os_str().is_empty() {
        if aside.is_some() {
            state.untrack();
        }
        fs::create_dir_all(&new_root)?;
        save_state(state)?;
        return Ok(match aside {
            Some(note) => format!("{note}; syncing to {}", new_root.display()),
            None => format!("syncing to {}", new_root.display()),
        });
    }

    let had_content = fs::read_dir(&old).map(|mut d| d.next().is_some()).unwrap_or(false);
    let note = if had_content && !new_root.exists() {
        match fs::rename(&old, &new_root) {
            Ok(()) => format!("moved {} to {}", old.display(), new_root.display()),
            Err(_) => {
                state.untrack();
                format!(
                    "syncing to {} (could not move across filesystems, so it will be fetched again; {} was left alone)",
                    new_root.display(),
                    old.display()
                )
            }
        }
    } else {
        // Somewhere that already exists: the next pass compares contents and
        // adopts anything identical rather than duplicating it.
        state.untrack();
        format!("syncing to {}", new_root.display())
    };

    let note = match aside {
        Some(moved) => format!("{moved}; {note}"),
        None => note,
    };
    fs::create_dir_all(&new_root)?;
    save_state(state)?;
    crate::log::write("INFO", &note);
    Ok(note)
}

pub fn state_path(account: &crate::account::Account) -> PathBuf {
    account.dir().join("state.json")
}

/// The account's sync state, `None` before its first sync.
pub fn load_state(account: &crate::account::Account) -> Result<Option<State>> {
    let file = state_path(account);
    match fs::read(&file) {
        Ok(bytes) => {
            let mut state: State = serde_json::from_slice(&bytes).with_context(|| format!("{} is corrupt", file.display()))?;
            state.file = file;
            Ok(Some(state))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("read {}", file.display())),
    }
}

/// The account's sync state, or an empty one that will be saved in its place.
pub fn open_state(account: &crate::account::Account) -> Result<State> {
    Ok(load_state(account)?.unwrap_or_else(|| State { file: state_path(account), ..Default::default() }))
}

pub fn save_state(state: &State) -> Result<()> {
    let path = &state.file;
    anyhow::ensure!(!path.as_os_str().is_empty(), "sync state for {} has nowhere to be saved", state.root.display());
    let bytes = serde_json::to_vec_pretty(state)?;
    crate::config::write_atomic(path, &bytes, 0o600)
}

/// One sync pass. `None` when nothing needed doing; otherwise the notable
/// lines (conflicts, errors) of the pass that ran.
pub async fn run<P: PGPProviderSync>(drive: &mut Drive<P>, state: &mut State, force: bool) -> Result<Option<Vec<String>>> {
    run_with(drive, state, force, true).await
}

/// As [`run`], but `check_local` says whether the local folder needs sweeping.
/// The daemon watches it with inotify and only sweeps when something fired,
/// on a timer, or when it cannot watch; the CLI always sweeps.
pub async fn run_with<P: PGPProviderSync>(
    drive: &mut Drive<P>,
    state: &mut State,
    force: bool,
    check_local: bool,
) -> Result<Option<Vec<String>>> {
    let _lock = if !state.file.as_os_str().is_empty() {
        let lock_path = state.file.with_file_name("sync.lock");
        match crate::config::lock_file(&lock_path, false)? {
            Some(guard) => Some(guard),
            None => return Ok(None),
        }
    } else {
        None
    };
    let mut notes: Vec<String> = Vec::new();
    claim_for_account(drive, state).await?;
    fs::create_dir_all(&state.root).with_context(|| format!("create {}", state.root.display()))?;
    let ignores = Ignores::load(&state.root);
    let events = drive.events(state.event_id.as_deref()).await?;
    let local = check_local && local_changed(state, &ignores);
    if !force && !events.refresh && events.changes.is_empty() && !local {
        state.event_id = Some(events.cursor);
        save_state(state)?;
        return Ok(None);
    }
    let drive: &Drive<P> = &*drive;

    let mut nodes: HashMap<String, Node<P::PrivateKey>> = HashMap::new();
    let mut to_trash: Vec<String> = Vec::new();
    let root = drive.root()?;
    let root_id = root.id.clone();
    nodes.insert(root_id.clone(), root);

    // ---- remote → local ---------------------------------------------------
    // The event stream names what changed, so normally only those links are
    // touched. The whole tree is walked only when forced, when the cursor is
    // too old for the stream, or when an event points at a parent this pass
    // has no record of.
    let mut seen: BTreeMap<String, Entry> = state.nodes.clone();
    let mut walk = force || events.refresh;
    if events.refresh && !force {
        // A cursor this old means everything since is unknown, so the walk
        // may compare a lot of files; better said up front than discovered.
        crate::log::write("INFO", "the change history is too old to follow; walking the whole tree");
    }
    if !walk {
        let notes_before = notes.len();
        walk = !apply_changes(drive, state, &ignores, &root_id, events.changes, &mut seen, &mut nodes, &mut to_trash, &mut notes).await?;
        if walk {
            to_trash.clear();
            notes.truncate(notes_before);
            crate::log::write("INFO", "event referred to an unknown folder; walking the tree");
        }
    }
    if walk {
        seen.clear();
        walk_tree(drive, state, &ignores, &root_id, &mut seen, &mut nodes, &mut to_trash, &mut notes).await?;
    }

    // ---- local → remote ---------------------------------------------------
    let mut by_path: HashMap<PathBuf, String> = seen.iter().map(|(id, e)| (e.path.clone(), id.clone())).collect();
    by_path.insert(PathBuf::new(), root_id.clone());
    let old_paths: HashMap<&PathBuf, &String> = state.nodes.iter().map(|(id, e)| (&e.path, id)).collect();

    let mut queue = VecDeque::from([PathBuf::new()]);
    let mut uploads: Vec<(PathBuf, String, String, Option<String>, PathBuf, i64, u64)> = Vec::new();
    while let Some(rel) = queue.pop_front() {
        let read_dir = match fs::read_dir(state.root.join(&rel)) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        let mut items: Vec<_> = read_dir.filter_map(|e| e.ok()).collect();
        items.sort_by_key(|e| e.file_name());
        for item in items {
            let name = item.file_name();
            // Judged by name before it is looked at: a download or a restore
            // still in progress may be renamed away any moment, and a file
            // that vanishes between the listing and the look fails the pass.
            if sync_name(&name).is_none() {
                continue;
            }
            let meta = match item.metadata() {
                Ok(m) => m,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            let Some((name, item_rel)) = synced(&ignores, &rel, &name, &meta) else { continue };
            if meta.is_dir() {
                if !by_path.contains_key(&item_rel) {
                    let parent_id = by_path[&rel].clone();
                    if !ensure_node(drive, &mut nodes, &parent_id).await? {
                        note(&mut notes, format!("error: push {}/: its parent folder is gone remotely", item_rel.display()));
                        continue;
                    }
                    match drive.create_folder(&nodes[&parent_id], name).await {
                        Ok(node) => {
                            crate::log::info(&format!("pushed {}/", item_rel.display()));
                            seen.insert(node.id.clone(), Entry { path: item_rel.clone(), is_folder: true, revision: None, mtime: 0, size: 0 });
                            by_path.insert(item_rel.clone(), node.id.clone());
                            nodes.insert(node.id.clone(), node);
                        }
                        Err(e) => {
                            note(&mut notes, format!("error: push {}/: {e:#}", item_rel.display()));
                            continue;
                        }
                    }
                }
                queue.push_back(item_rel);
                continue;
            }
            let mtime = mtime_of(&meta);
            let (mut existing, changed) = match by_path.get(&item_rel) {
                Some(id) => (Some(id.clone()), !local_matches(&meta, &seen[id])),
                // Tracked before but missing from this pass: its download failed
                // above. Pushing now would send a half-known file, so leave it.
                None if old_paths.contains_key(&item_rel) => continue,
                None => (None, true),
            };
            if !changed {
                continue;
            }
            let parent_id = by_path[&rel].clone();
            if !ensure_node(drive, &mut nodes, &parent_id).await? {
                note(&mut notes, format!("error: push {}: its parent folder is gone remotely", item_rel.display()));
                continue;
            }
            // An edited file whose remote copy vanished meanwhile goes up as new.
            if let Some(id) = &existing {
                if !ensure_node(drive, &mut nodes, id).await? {
                    existing = None;
                }
            }
            uploads.push((item_rel, name.to_owned(), parent_id, existing, item.path(), mtime, meta.len()));
        }
        // Each file is a draft, a prepare, a PUT and a seal in sequence, so a
        // few small files in flight together cost what one did alone.
        let results: Vec<_> = {
            use std::os::unix::fs::OpenOptionsExt;
            let nodes = &nodes;
            stream::iter(uploads.drain(..))
                .map(|(item_rel, name, parent_id, existing, path, mtime, size)| async move {
                    let existing_node = existing.as_ref().map(|id| &nodes[id]);
                    let r = match fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW).open(&path) {
                        Ok(mut f) => drive.upload(&nodes[&parent_id], &name, existing_node, &mut f, mtime).await,
                        Err(e) => Err(anyhow::Error::from(e).context("open")),
                    };
                    (item_rel, mtime, size, r)
                })
                .buffer_unordered(UPLOAD_IN_FLIGHT)
                .collect()
                .await
        };
        for (item_rel, mtime, size, r) in results {
            match r {
                Ok((id, revision)) => {
                    crate::log::info(&format!("pushed {} ({size} bytes)", item_rel.display()));
                    seen.insert(id.clone(), Entry { path: item_rel.clone(), is_folder: false, revision: Some(revision), mtime, size });
                    by_path.insert(item_rel, id);
                }
                Err(e) => note(&mut notes, format!("error: push {}: {e:#}", item_rel.display())),
            }
        }
    }

    if let Err(e) = drive.trash(&to_trash).await {
        note(&mut notes, format!("error: trash: {e:#}"));
    }

    // ---- gone remotely (after a walk): remove locally, files first and
    // directories deepest-first, only what we wrote and the user hasn't touched.
    if walk {
        let mut gone_files: Vec<&Entry> = Vec::new();
        let mut gone_dirs: Vec<&Entry> = Vec::new();
        for (id, old) in &state.nodes {
            if seen.contains_key(id) || to_trash.contains(id) || ignores.is_ignored(&old.path, old.is_folder) {
                continue;
            }
            if old.is_folder {
                gone_dirs.push(old);
            } else {
                gone_files.push(old);
            }
        }
        for old in gone_files {
            remove_local(state, old, &mut notes);
        }
        gone_dirs.sort_by_key(|e| std::cmp::Reverse(e.path.components().count()));
        for old in gone_dirs {
            remove_local(state, old, &mut notes);
        }
    }

    state.nodes = seen;
    state.event_id = Some(events.cursor);
    save_state(state)?;
    Ok(Some(notes))
}

fn note(notes: &mut Vec<String>, s: String) {
    crate::log::warn(&s);
    notes.push(s);
}

/// Applies one batch of events. Returns `false` when something in it cannot
/// be placed, in which case the caller walks the tree instead.
#[allow(clippy::too_many_arguments)]
async fn apply_changes<P: PGPProviderSync>(
    drive: &Drive<P>,
    state: &State,
    ignores: &Ignores,
    root_id: &str,
    changes: Vec<crate::drive::Change>,
    seen: &mut BTreeMap<String, Entry>,
    nodes: &mut HashMap<String, Node<P::PrivateKey>>,
    to_trash: &mut Vec<String>,
    notes: &mut Vec<String>,
) -> Result<bool> {
    let mut fetch: Vec<String> = Vec::new();
    let mut touched: HashSet<String> = HashSet::new();
    // Ids that left the tracked set this pass; their children go with them.
    let mut dropped: HashSet<String> = HashSet::new();
    for change in changes {
        touched.insert(change.link_id.clone());
        if change.gone {
            remove_gone(state, seen, &change.link_id, &mut dropped, notes);
        } else {
            fetch.push(change.link_id);
        }
    }
    let mut pending: Vec<Node<P::PrivateKey>> = Vec::new();
    let mut keep_parents: HashSet<String> = HashSet::new();
    for (id, node) in drive.nodes_by_ids(&fetch).await? {
        match node {
            Some(n) => {
                // Any folder containing a remotely added or modified node must
                // NOT be trashed just because it was deleted locally.
                let mut cur = n.parent_id.as_deref();
                while let Some(pid) = cur {
                    if pid == root_id || !keep_parents.insert(pid.to_owned()) {
                        break;
                    }
                    cur = seen
                        .get(pid)
                        .and_then(|e| e.path.parent())
                        .and_then(|parent_path| {
                            if parent_path.as_os_str().is_empty() {
                                Some(root_id)
                            } else {
                                seen.iter().find(|(_, se)| se.is_folder && se.path == parent_path).map(|(k, _)| k.as_str())
                            }
                        });
                }
                pending.push(n);
            }
            // Gone between the event and now.
            None => remove_gone(state, seen, &id, &mut dropped, notes),
        }
    }

    // Deleted locally and untouched remotely (and holding no remotely added or
    // edited descendants): trash it. A folder's children go with it, so only
    // the topmost missing path is sent.
    let mut missing: Vec<(String, PathBuf, bool)> = seen
        .iter()
        .filter(|(id, e)| !touched.contains(*id) && !keep_parents.contains(*id) && !state.root.join(&e.path).exists())
        .map(|(id, e)| (id.clone(), e.path.clone(), e.is_folder))
        .collect();
    missing.sort_by(|a, b| a.1.cmp(&b.1));
    let mut trashed_paths: Vec<PathBuf> = Vec::new();
    for (id, path, _is_folder) in missing {
        seen.remove(&id);
        if trashed_paths.iter().any(|p| path.starts_with(p)) {
            dropped.insert(id);
            continue;
        }
        crate::log::info(&format!("trash {} (deleted locally)", path.display()));
        to_trash.push(id.clone());
        dropped.insert(id);
        trashed_paths.push(path);
    }
    // Recreate locally-deleted folders that have remotely modified/added children.
    for pid in &keep_parents {
        if let Some(entry) = seen.get(pid).filter(|e| e.is_folder) {
            let local = state.root.join(&entry.path);
            if !local.exists() {
                crate::config::check_no_symlinks(&state.root, &entry.path)?;
                let _ = fs::create_dir_all(&local);
            }
        }
    }
    // Events are not ordered parent-first, so apply in rounds: a node waits
    // until its parent is placed or dropped. Anything still waiting at the end
    // has a parent this pass knows nothing about, and only a walk can place it.
    while !pending.is_empty() {
        let before = pending.len();
        let mut waiting = Vec::new();
        for node in pending {
            let parent = node.parent_id.as_deref().unwrap_or("");
            let parent_rel = if parent == root_id {
                PathBuf::new()
            } else if let Some(e) = seen.get(parent).filter(|e| e.is_folder) {
                e.path.clone()
            } else if dropped.contains(parent) {
                seen.remove(&node.id);
                dropped.insert(node.id.clone());
                continue;
            } else {
                waiting.push(node);
                continue;
            };
            let Some(name) = safe_name(&node.name) else {
                crate::log::warn(&format!("skip: unsafe name {:?}", node.name));
                continue;
            };
            let node_rel = parent_rel.join(name);
            if ignores.is_ignored(&node_rel, node.is_folder) {
                seen.remove(&node.id);
                continue;
            }
            let old = seen.get(&node.id).cloned();
            match apply_node(drive, state, &node, node_rel, old.as_ref(), to_trash, notes).await? {
                Some(entry) => {
                    // A folder moved on disk took its subtree with it; keep the
                    // recorded paths of everything under it in step.
                    if let (true, Some(old)) = (node.is_folder, &old) {
                        if old.path != entry.path {
                            for e in seen.values_mut() {
                                if let Ok(rest) = e.path.strip_prefix(&old.path) {
                                    e.path = entry.path.join(rest);
                                }
                            }
                        }
                    }
                    seen.insert(node.id.clone(), entry);
                }
                None => {
                    // Trashed, or a conflict kept: nothing under it is tracked either.
                    if let Some(old) = &old {
                        if old.is_folder {
                            let under: Vec<String> = seen.iter().filter(|(_, e)| e.path.starts_with(&old.path)).map(|(k, _)| k.clone()).collect();
                            for k in under {
                                seen.remove(&k);
                                dropped.insert(k);
                            }
                        }
                    }
                    seen.remove(&node.id);
                    dropped.insert(node.id.clone());
                }
            }
            nodes.insert(node.id.clone(), node);
        }
        if waiting.len() == before {
            return Ok(false);
        }
        pending = waiting;
    }
    Ok(true)
}

/// The full tree, breadth first: every folder on one level is listed at once,
/// then its children are handled in order.
#[allow(clippy::too_many_arguments)]
async fn walk_tree<P: PGPProviderSync>(
    drive: &Drive<P>,
    state: &State,
    ignores: &Ignores,
    root_id: &str,
    seen: &mut BTreeMap<String, Entry>,
    nodes: &mut HashMap<String, Node<P::PrivateKey>>,
    to_trash: &mut Vec<String>,
    notes: &mut Vec<String>,
) -> Result<()> {
    let mut level = vec![(root_id.to_owned(), PathBuf::new())];
    let mut disk_paths: HashMap<String, PathBuf> = state.nodes.iter().map(|(k, e)| (k.clone(), e.path.clone())).collect();
    while !level.is_empty() {
        let listed: Vec<Result<Vec<Node<P::PrivateKey>>>> = {
            let nodes = &*nodes;
            stream::iter(level.iter())
                .map(|(id, _)| async move { drive.list(&nodes[id]).await })
                .buffered(LIST_IN_FLIGHT)
                .collect()
                .await
        };
        let (mut files, mut folders) = (Vec::new(), Vec::new());
        for ((_, rel), children) in level.into_iter().zip(listed) {
            for node in children? {
                let Some(name) = safe_name(&node.name) else {
                    crate::log::warn(&format!("skip: unsafe name {:?}", node.name));
                    continue;
                };
                let node_rel = rel.join(name);
                if ignores.is_ignored(&node_rel, node.is_folder) {
                    continue;
                }
                match node.is_folder {
                    true => folders.push((node, node_rel)),
                    false => files.push((node, node_rel)),
                }
            }
        }
        // Files before the folders beside them: a file moved out of a folder
        // that is itself being renamed must find its old path still there.
        // Their parents were handled a level up, so nothing else is in the
        // way, and they go side by side.
        let done: Vec<_> = stream::iter(files)
            .map(|(node, node_rel)| {
                let old_entry = state.nodes.get(&node.id).cloned().map(|mut e| {
                    if let Some(p) = disk_paths.get(&node.id) {
                        e.path = p.clone();
                    }
                    e
                });
                async move {
                    let (mut trash, mut file_notes) = (Vec::new(), Vec::new());
                    let r = apply_node(drive, state, &node, node_rel, old_entry.as_ref(), &mut trash, &mut file_notes).await;
                    (node, r, trash, file_notes)
                }
            })
            .buffer_unordered(DOWNLOAD_IN_FLIGHT)
            .collect()
            .await;
        for (node, r, trash, file_notes) in done {
            to_trash.extend(trash);
            notes.extend(file_notes);
            if let Some(entry) = r? {
                seen.insert(node.id.clone(), entry);
            }
            nodes.insert(node.id.clone(), node);
        }
        let mut next_level = Vec::new();
        for (node, node_rel) in folders {
            let old = state.nodes.get(&node.id).cloned().map(|mut e| {
                if let Some(p) = disk_paths.get(&node.id) {
                    e.path = p.clone();
                }
                e
            });
            // If this tracked folder is missing locally, inspect its remote
            // children before trashing: if any child was added or modified
            // remotely, restore instead of trashing the whole folder.
            if let Some(ref old_entry) = old
                && !state.root.join(&node_rel).exists()
                && !(old_entry.path != node_rel && state.root.join(&old_entry.path).exists())
            {
                if !folder_has_remote_changes(drive, state, &node).await? {
                    crate::log::info(&format!("trash {} (deleted locally)", node_rel.display()));
                    to_trash.push(node.id.clone());
                    nodes.insert(node.id.clone(), node);
                    continue;
                }
                note(
                    notes,
                    format!("{} was deleted locally but has remote changes; restoring", node_rel.display()),
                );
                crate::config::check_no_symlinks(&state.root, &node_rel)?;
                fs::create_dir_all(state.root.join(&node_rel))?;
                seen.insert(node.id.clone(), Entry { path: node_rel.clone(), is_folder: true, revision: None, mtime: 0, size: 0 });
                next_level.push((node.id.clone(), node_rel));
                nodes.insert(node.id.clone(), node);
                continue;
            }
            let prev_path = old.as_ref().map(|e| e.path.clone());
            if let Some(entry) = apply_node(drive, state, &node, node_rel.clone(), old.as_ref(), to_trash, notes).await? {
                if let Some(from) = prev_path
                    && from != node_rel
                {
                    for p in disk_paths.values_mut() {
                        if let Ok(tail) = p.strip_prefix(&from) {
                            *p = node_rel.join(tail);
                        }
                    }
                }
                next_level.push((node.id.clone(), node_rel));
                seen.insert(node.id.clone(), entry);
            }
            nodes.insert(node.id.clone(), node);
        }
        level = next_level;
    }
    Ok(())
}

/// Checks whether a locally-deleted remote folder contains any untracked or
/// remotely-modified descendant so local folder deletion never discards
/// another device's edits or additions.
async fn folder_has_remote_changes<P: PGPProviderSync>(
    drive: &Drive<P>,
    state: &State,
    folder: &Node<P::PrivateKey>,
) -> Result<bool> {
    let mut stack = vec![drive.dup(folder)?];
    while let Some(dir) = stack.pop() {
        for child in drive.list(&dir).await? {
            match state.nodes.get(&child.id) {
                None => return Ok(true),
                Some(old) if !child.is_folder && old.revision != child.revision => return Ok(true),
                Some(_) if child.is_folder => stack.push(child),
                Some(_) => {}
            }
        }
    }
    Ok(false)
}

/// What one remote node means for the local folder: a move to apply, a
/// local deletion to propagate, a folder to create, or a file to bring up to
/// date. Returns the entry to record, or `None` when the node is not tracked
/// this round (trashed, conflict kept, or failed).
async fn apply_node<P: PGPProviderSync>(
    drive: &Drive<P>,
    state: &State,
    node: &Node<P::PrivateKey>,
    node_rel: PathBuf,
    old: Option<&Entry>,
    to_trash: &mut Vec<String>,
    notes: &mut Vec<String>,
) -> Result<Option<Entry>> {
    crate::config::check_no_symlinks(&state.root, &node_rel)?;
    let local = state.root.join(&node_rel);

    // Same content under a new name or parent: rename instead of re-fetching.
    if let Some(old) = old {
        crate::config::check_no_symlinks(&state.root, &old.path)?;
        let old_local = state.root.join(&old.path);
        if old.path != node_rel && old.revision == node.revision && old_local.exists() && !local.exists() {
            fs::rename(&old_local, &local).with_context(|| format!("rename {}", old_local.display()))?;
            crate::log::info(&format!("moved {} -> {}", old.path.display(), node_rel.display()));
        }
    }

    // Gone locally: the user deleted it. Trash it remotely, unless the remote
    // also changed — then the remote version comes back instead, because a
    // delete must not discard someone else's edit.
    if let Some(old) = old {
        if !local.exists() {
            if !node.is_folder && old.revision == node.revision {
                crate::log::info(&format!("trash {} (deleted locally)", node_rel.display()));
                to_trash.push(node.id.clone());
                return Ok(None);
            }
            if !node.is_folder {
                note(notes, format!("{} was deleted locally but changed remotely; restoring the remote version", node_rel.display()));
            }
        }
    }

    if node.is_folder {
        if fs::symlink_metadata(&local).is_ok_and(|m| m.is_file()) {
            let copy = keep_local_copy(&local, "is a folder remotely", notes)?;
            note(notes, format!("conflict: {} kept as {}", node_rel.display(), copy));
        }
        fs::create_dir_all(&local)?;
        return Ok(Some(Entry { path: node_rel, is_folder: true, revision: None, mtime: 0, size: 0 }));
    }
    match sync_file(drive, node, &local, old, notes).await {
        Ok(Some((mtime, size))) => Ok(Some(Entry { path: node_rel, is_folder: false, revision: node.revision.clone(), mtime, size })),
        Ok(None) => Ok(None), // conflict: kept local, not tracked this round
        Err(e) => {
            note(notes, format!("error: {}: {e:#}", node_rel.display()));
            Ok(None)
        }
    }
}

/// A link the events say is trashed or deleted: forget it, and remove what we
/// wrote for it if the user left it alone. A folder takes its recorded
/// subtree with it, files first, then whatever directories are empty.
fn remove_gone(state: &State, seen: &mut BTreeMap<String, Entry>, id: &str, dropped: &mut HashSet<String>, notes: &mut Vec<String>) {
    let Some(old) = seen.remove(id) else { return };
    dropped.insert(id.to_owned());
    if !old.is_folder {
        remove_local(state, &old, notes);
        return;
    }
    let under: Vec<(String, Entry)> = seen
        .iter()
        .filter(|(_, e)| e.path.starts_with(&old.path))
        .map(|(k, e)| (k.clone(), e.clone()))
        .collect();
    let mut dirs = vec![old.path.clone()];
    for (child_id, e) in under {
        seen.remove(&child_id);
        dropped.insert(child_id);
        if e.is_folder {
            dirs.push(e.path);
        } else {
            remove_local(state, &e, notes);
        }
    }
    dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    for d in dirs {
        let local = state.root.join(&d);
        match fs::remove_dir(&local) {
            Ok(()) => crate::log::info(&format!("removed {}/", d.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => note(notes, format!("keep: {} removed remotely but not empty locally", d.display())),
        }
    }
}

/// Deletes one recorded path locally, only if it is still exactly what we wrote.
fn remove_local(state: &State, old: &Entry, notes: &mut Vec<String>) {
    if crate::config::check_no_symlinks(&state.root, &old.path).is_err() {
        return;
    }
    let local = state.root.join(&old.path);
    let Ok(meta) = fs::symlink_metadata(&local) else { return };
    if meta.file_type().is_symlink() {
        return;
    }
    if old.is_folder {
        if fs::read_dir(&local).map(|mut d| d.next().is_none()).unwrap_or(false) {
            let _ = fs::remove_dir(&local);
            crate::log::info(&format!("removed {}/", old.path.display()));
        } else {
            note(notes, format!("keep: {} removed remotely but not empty locally", old.path.display()));
        }
    } else if local_matches(&meta, old) {
        let _ = fs::remove_file(&local);
        crate::log::info(&format!("removed {}", old.path.display()));
    } else {
        note(notes, format!("keep: {} removed remotely but edited locally", old.path.display()));
    }
}

/// Makes sure `nodes` holds the node with `id`, from the folder cache or a
/// fetch. `false` means it no longer exists remotely.
async fn ensure_node<P: PGPProviderSync>(
    drive: &Drive<P>,
    nodes: &mut HashMap<String, Node<P::PrivateKey>>,
    id: &str,
) -> Result<bool> {
    if nodes.contains_key(id) {
        return Ok(true);
    }
    let fetched = match drive.cached_folder(id) {
        Some(n) => Some(n),
        None => drive.nodes_by_ids(std::slice::from_ref(&id.to_owned())).await?.into_iter().next().and_then(|(_, n)| n),
    };
    match fetched {
        Some(n) => {
            nodes.insert(id.to_owned(), n);
            Ok(true)
        }
        None => Ok(false),
    }
}

/// Makes sure this folder belongs to the account that is signed in.
///
/// Tracked entries name links inside one account's volume. Applying them to
/// another account's Drive would upload one person's files to the other and
/// delete the ones it could not find, so a folder recorded for a different
/// volume is refused outright.
///
/// A record from before the volume was tracked is settled by asking: a sample
/// of the links it names either exists in this Drive or it does not. Nothing
/// existing is proof enough to stop, because that is what a folder belonging
/// to somebody else looks like.
async fn claim_for_account<P: PGPProviderSync>(drive: &Drive<P>, state: &mut State) -> Result<()> {
    let current = drive.volume_id();
    match &state.volume_id {
        Some(recorded) if recorded == current => return Ok(()),
        Some(_) => return Err(mismatch(state, drive)),
        None => {}
    }
    if !state.nodes.is_empty() {
        let sample: Vec<String> = state.nodes.keys().take(PROBE).cloned().collect();
        let found = match drive.nodes_by_ids(&sample).await {
            Ok(links) => links.iter().filter(|(_, node)| node.is_some()).count(),
            // A volume that will not answer for these links is not one that
            // can be shown to own them.
            Err(e) => {
                crate::log::warn(&format!("could not check who {} belongs to: {e:#}", state.root.display()));
                0
            }
        };
        if found == 0 {
            return Err(mismatch(state, drive));
        }
        crate::log::write("INFO", &format!("{} belongs to {}", state.root.display(), drive.email()));
    }
    state.volume_id = Some(current.to_owned());
    Ok(())
}

/// How many tracked links are checked against the volume. One call, and one
/// survivor is all it takes to settle it.
const PROBE: usize = 20;

fn mismatch<P: PGPProviderSync>(state: &State, drive: &Drive<P>) -> anyhow::Error {
    anyhow!(
        "{} holds files synced with a different Proton account than {}. \
         Sign in to the account it belongs to, or point kpdrive at another folder. \
         If this folder is meant for {}, re-adopt it with: kpdrive sync --adopt",
        state.root.display(),
        drive.email(),
        drive.email()
    )
}

/// Cheap local scan: anything new, edited or deleted since the last pass?
fn local_changed(state: &State, ignores: &Ignores) -> bool {
    let by_path: HashMap<&PathBuf, &Entry> = state.nodes.values().map(|e| (&e.path, e)).collect();
    for entry in state.nodes.values() {
        if !ignores.is_ignored(&entry.path, entry.is_folder) && !state.root.join(&entry.path).exists() {
            return true;
        }
    }
    let mut queue = VecDeque::from([PathBuf::new()]);
    while let Some(rel) = queue.pop_front() {
        let Ok(dir) = fs::read_dir(state.root.join(&rel)) else { continue };
        for item in dir.filter_map(|e| e.ok()) {
            let name = item.file_name();
            let Ok(meta) = item.metadata() else { continue };
            // What sync leaves alone must not keep waking the daemon.
            let Some((_, item_rel)) = synced(ignores, &rel, &name, &meta) else { continue };
            match by_path.get(&item_rel) {
                None => return true,
                Some(e) if meta.is_file() && !local_matches(&meta, e) => return true,
                _ => {}
            }
            if meta.is_dir() {
                queue.push_back(item_rel);
            }
        }
    }
    false
}

/// Brings `local` up to date with `node`. Returns the (mtime, size) recorded.
///
/// When the local file also changed, or we have no record of it at all, the
/// remote bytes are fetched first and compared: identical contents are a
/// bookkeeping gap, not a conflict, and must not spawn a copy. Only a real
/// content difference moves the local version aside.
async fn sync_file<P: PGPProviderSync>(
    drive: &Drive<P>,
    node: &Node<P::PrivateKey>,
    local: &Path,
    old: Option<&Entry>,
    notes: &mut Vec<String>,
) -> Result<Option<(i64, u64)>> {
    use std::os::unix::fs::OpenOptionsExt;
    let local_meta = fs::symlink_metadata(local).ok();
    if local_meta.as_ref().is_some_and(|m| m.file_type().is_symlink()) {
        anyhow::bail!("refusing to overwrite symlink {}", local.display());
    }
    if let (Some(_), Some(old)) = (&local_meta, old) {
        if old.revision == node.revision {
            // Remote unchanged. Either nothing happened, or the user edited it;
            // returning the *recorded* mtime/size either way is what lets the
            // push step notice the edit and send it.
            return Ok(Some((old.mtime, old.size)));
        }
    }

    // Reasons the local copy might be worth keeping: it was edited while the
    // remote changed too, or we have no record of it and cannot assume.
    let why = local_meta.as_ref().and_then(|meta| match old {
        Some(old) if !local_matches(meta, old) => Some("edited locally and remotely"),
        None => Some("exists locally and remotely"),
        Some(_) => None, // ours, untouched: the remote update just lands
    });
    if let (Some(why), Some(meta)) = (why, &local_meta) {
        // The uploader's SHA-1 settles it without fetching anything, which is
        // what makes adopting a folder afresh take minutes rather than hours.
        // A file of another size cannot match, so is not even read.
        if let Some((size, sha1)) = drive.content_digest(node) {
            if size.is_none_or(|s| s == meta.len()) && sha1_of(local).is_ok_and(|mine| mine == sha1) {
                crate::log::info(&format!("matched {} by checksum", local.display()));
                return Ok(Some((mtime_of(meta), meta.len())));
            }
        }
        // Comparing costs a whole download, and a folder adopted afresh can
        // hold thousands of these, so each is said before it starts.
        crate::log::info(&format!("comparing {} with Proton: {why}", local.display()));
    }

    let tmp = local.with_file_name(format!(
        ".{}.{}{PART_SUFFIX}",
        local.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
        std::process::id()
    ));
    let _ = fs::remove_file(&tmp);
    struct PartGuard(PathBuf);
    impl Drop for PartGuard {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }
    let guard = PartGuard(tmp.clone());
    let f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&tmp)?;
    let mut out = std::io::BufWriter::new(f);
    let size = drive.download(node, &mut out).await?;
    std::io::Write::flush(&mut out)?;
    let file = out.into_inner().map_err(|e| e.into_error())?;
    let mtime = node.modify_time;
    file.set_modified(UNIX_EPOCH + Duration::from_secs(mtime.max(0) as u64))?;
    file.sync_all()?;
    drop(file);

    let mut quiet = false;
    if let Some(why) = why {
        if same_contents(local, &tmp).unwrap_or(false) {
            // The bytes already agree; nothing to keep, nothing more to report.
            quiet = true;
        } else {
            keep_local_copy(local, why, notes)?;
        }
    }

    fs::rename(&tmp, local)?;
    std::mem::forget(guard);
    if !quiet {
        crate::log::info(&format!("fetched {} ({size} bytes)", local.display()));
    }
    Ok(Some((mtime, size)))
}

/// A file's SHA-1, lowercase hex, as Proton's clients record it.
fn sha1_of(path: &Path) -> Result<String> {
    use sha1::{Digest, Sha1};
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha1::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = std::io::Read::read(&mut file, &mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Byte-for-byte comparison, cheapest checks first.
fn same_contents(a: &Path, b: &Path) -> Result<bool> {
    let (mut a, mut b) = (fs::File::open(a)?, fs::File::open(b)?);
    if a.metadata()?.len() != b.metadata()?.len() {
        return Ok(false);
    }
    let (mut buf_a, mut buf_b) = (vec![0u8; 64 * 1024], vec![0u8; 64 * 1024]);
    loop {
        let n = std::io::Read::read(&mut a, &mut buf_a)?;
        if n == 0 {
            return Ok(true);
        }
        std::io::Read::read_exact(&mut b, &mut buf_b[..n])?;
        if buf_a[..n] != buf_b[..n] {
            return Ok(false);
        }
    }
}

/// Moves `local` aside so the remote version can take its name, and reports it.
/// Returns the copy's file name. The copy is untracked, so the push step in the
/// same pass uploads it as a new file.
fn keep_local_copy(local: &Path, why: &str, notes: &mut Vec<String>) -> Result<String> {
    let when = fs::metadata(local).map(|m| mtime_of(&m)).unwrap_or(0);
    let copy = conflict_copy(local, when);
    fs::rename(local, &copy).with_context(|| format!("rename {} aside", local.display()))?;
    let name = copy.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let s = format!("conflict: {} {why}; local version kept as {name}", local.display());
    crate::log::warn(&s);
    notes.push(s);
    Ok(name)
}

/// `report.txt` → `report (conflict copy 2026-09-19 20-15-03).txt`, stamped with
/// the local version's mtime. Counts up rather than ever landing on a name that
/// already exists.
fn conflict_copy(local: &Path, when: i64) -> PathBuf {
    tagged_copy(local, "conflict copy", when)
}

/// A free name beside `local` that says what the file is: `report.txt` →
/// `report (<tag> 2026-09-19 20-15-03).txt`.
pub(crate) fn tagged_copy(local: &Path, tag: &str, when: i64) -> PathBuf {
    let stem = local.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    let ext = local.extension().and_then(|e| e.to_str());
    let (y, m, d, hh, mi, ss) = crate::drive::civil_utc(when);
    let stamp = format!("{y:04}-{m:02}-{d:02} {hh:02}-{mi:02}-{ss:02}");
    let mut n = 1;
    loop {
        let count = if n == 1 { String::new() } else { format!(" {n}") };
        let name = match ext {
            Some(ext) => format!("{stem} ({tag} {stamp}{count}).{ext}"),
            None => format!("{stem} ({tag} {stamp}{count})"),
        };
        let path = local.with_file_name(name);
        if !path.exists() {
            return path;
        }
        n += 1;
    }
}

pub(crate) fn mtime_of(meta: &fs::Metadata) -> i64 {
    meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// A local file is "ours and untouched" when size and mtime still match what we recorded.
pub fn local_matches(meta: &fs::Metadata, entry: &Entry) -> bool {
    meta.len() == entry.size && mtime_of(meta) == entry.mtime
}

/// Names come from the server decrypted but untrusted; never let one escape the folder.
fn safe_name(name: &str) -> Option<&str> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\0') {
        None
    } else {
        Some(name)
    }
}

/// `name` when sync can use it at all: text, safe, and not a download still
/// in progress.
fn sync_name(name: &std::ffi::OsStr) -> Option<&str> {
    name.to_str().and_then(safe_name).filter(|name| !name.ends_with(PART_SUFFIX))
}

/// What sync makes of the entry `name` of the folder `parent` (relative to the
/// sync folder): its name and relative path when it is a file or a folder that
/// syncs, `None` when it is left alone. That is a name sync cannot use, a
/// download still in progress, anything the ignore files exclude, and what is
/// neither a file nor a folder, a symlink included (`meta` must not have
/// followed one). The one place this is decided, so the sweep, the push and
/// the backup always agree on what the folder holds.
pub(crate) fn synced<'a>(ignores: &Ignores, parent: &Path, name: &'a std::ffi::OsStr, meta: &fs::Metadata) -> Option<(&'a str, PathBuf)> {
    let name = sync_name(name)?;
    if !(meta.is_dir() || meta.is_file()) {
        return None;
    }
    let rel = parent.join(name);
    (!ignores.is_ignored(&rel, meta.is_dir())).then_some((name, rel))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_ignore_file_is_not_worth_a_warning() {
        let dir = std::env::temp_dir().join(format!("kpdrive-noign-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let e = GitignoreBuilder::new(&dir).add(dir.join(IGNORE_FILE)).expect("absent file errors");
        assert!(!worth_reporting(&e), "absent ignore file logged as: {e}");
        let bad = ignore::Error::Glob { glob: Some("[".into()), err: "unclosed".into() };
        assert!(worth_reporting(&bad), "a real parse error must still be logged");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn asks_only_when_the_folder_holds_someone_elses_files() {
        let dir = std::env::temp_dir().join(format!("kpdrive-occ-{}", std::process::id()));
        let root = dir.join("dest");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&root).unwrap();
        let mut state = State { root: root.clone(), ..State::default() };

        assert!(folder_question(&state, &root).is_none(), "an empty folder needs no question");
        assert!(folder_question(&state, &dir.join("absent")).is_none(), "nor does one that is not there");

        fs::write(root.join(IGNORE_FILE), "*.tmp\n").unwrap();
        fs::write(root.join(format!("half-done{PART_SUFFIX}")), "").unwrap();
        assert!(folder_question(&state, &root).is_none(), "our own files are not the user's");

        fs::write(root.join("theirs.txt"), "hello").unwrap();
        let question = folder_question(&state, &root).expect("a file of theirs is worth asking about");
        assert!(question.contains("1 item"), "{question}");

        state.nodes.insert("id".into(), Entry { path: PathBuf::from("theirs.txt"), is_folder: false, revision: None, mtime: 0, size: 5 });
        assert!(folder_question(&state, &root).is_none(), "a folder already being synced is not a question");

        // Moving aside leaves an empty folder behind and never overwrites.
        state.nodes.clear();
        move_aside(&root).unwrap();
        assert!(root.exists() && fs::read_dir(&root).unwrap().next().is_none());
        assert!(dir.join("dest.before-kpdrive").join("theirs.txt").exists());
        fs::write(root.join("again.txt"), "x").unwrap();
        move_aside(&root).unwrap();
        assert!(dir.join("dest.before-kpdrive-2").join("again.txt").exists(), "the first move is kept");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ignore_rules() {
        let dir = std::env::temp_dir().join(format!("kpdrive-ignore-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join(IGNORE_FILE),
            "*.tmp\nbuild/\n!keep.tmp\n**/node_modules/\n/only-at-root.txt\n",
        )
        .unwrap();
        let ig = Ignores::load(&dir);
        assert!(ig.is_ignored(Path::new("a.tmp"), false));
        assert!(ig.is_ignored(Path::new("deep/inside/a.tmp"), false), "patterns are not anchored");
        assert!(!ig.is_ignored(Path::new("keep.tmp"), false), "negation wins by being last");
        assert!(ig.is_ignored(Path::new("build"), true), "trailing slash means the folder");
        assert!(ig.is_ignored(Path::new("build/out.o"), false), "and everything under it");
        assert!(ig.is_ignored(Path::new("web/node_modules"), true));
        assert!(ig.is_ignored(Path::new("only-at-root.txt"), false));
        assert!(!ig.is_ignored(Path::new("sub/only-at-root.txt"), false), "leading slash anchors");
        assert!(!ig.is_ignored(Path::new("notes.txt"), false));
        assert!(!ig.is_ignored(Path::new(""), true), "the root is never ignored");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn gitignore_files_apply_to_their_own_folder() {
        let dir = std::env::temp_dir().join(format!("kpdrive-gitignore-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("app/src")).unwrap();
        fs::create_dir_all(dir.join("app/target/sub")).unwrap();
        fs::create_dir_all(dir.join("other")).unwrap();
        fs::write(dir.join(".gitignore"), "*.log\n").unwrap();
        fs::write(dir.join("app/.gitignore"), "/target/\n.env\n*.o\n!important.log\n").unwrap();
        fs::write(dir.join("app/src/.gitignore"), "!keep.o\n").unwrap();
        // Inside an ignored folder, so never read.
        fs::write(dir.join("app/target/.gitignore"), "!*\n").unwrap();
        fs::write(dir.join(IGNORE_FILE), "!app/.env\n").unwrap();

        let ig = Ignores::load(&dir);
        assert!(ig.is_ignored(Path::new("a.log"), false), "the top .gitignore applies");
        assert!(ig.is_ignored(Path::new("other/b.log"), false), "and below it");
        assert!(!ig.is_ignored(Path::new("app/important.log"), false), "a nearer one overrides it");
        assert!(ig.is_ignored(Path::new("app/target"), true));
        assert!(ig.is_ignored(Path::new("app/target/sub/x"), false), "nothing comes back from an ignored folder");
        assert!(!ig.is_ignored(Path::new("other/target"), true), "anchored to its own folder");
        assert!(ig.is_ignored(Path::new("app/src/a.o"), false));
        assert!(!ig.is_ignored(Path::new("app/src/keep.o"), false));
        assert!(!ig.is_ignored(Path::new("other/a.o"), false), "rules stay in their folder");
        assert!(!ig.is_ignored(Path::new("app/.env"), false), ".protonignore has the last word");
        assert!(!ig.is_ignored(Path::new("app/.gitignore"), false), "the files themselves sync");
        assert!(!ig.git.contains_key(Path::new("app/target")));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn protonignore_files_apply_to_their_own_folder() {
        let dir = std::env::temp_dir().join(format!("kpdrive-nested-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("app/cache")).unwrap();
        fs::create_dir_all(dir.join("other")).unwrap();
        fs::create_dir_all(dir.join("skip/inner")).unwrap();
        fs::write(dir.join(IGNORE_FILE), "*.tmp\nskip/\n").unwrap();
        fs::write(dir.join("app").join(IGNORE_FILE), "/cache/\n!keep.tmp\n.env\n!secret.key\n").unwrap();
        fs::write(dir.join("app/.gitignore"), "*.key\n").unwrap();
        // Inside a folder the top file ignores, so never read.
        fs::write(dir.join("skip").join(IGNORE_FILE), "!*\n").unwrap();

        let ig = Ignores::load(&dir);
        assert!(ig.is_ignored(Path::new("app/cache"), true), "a nested file applies");
        assert!(ig.is_ignored(Path::new("app/cache/x.bin"), false), "and below its folder");
        assert!(!ig.is_ignored(Path::new("other/cache"), true), "anchored to its own folder");
        assert!(ig.is_ignored(Path::new("app/a.tmp"), false), "the top file still applies inside");
        assert!(!ig.is_ignored(Path::new("app/keep.tmp"), false), "a nearer file overrules it");
        assert!(ig.is_ignored(Path::new("other/keep.tmp"), false), "but only in its own folder");
        assert!(ig.is_ignored(Path::new("app/.env"), false));
        assert!(!ig.is_ignored(Path::new("other/.env"), false));
        assert!(ig.is_ignored(Path::new("app/other.key"), false), "the .gitignore beside it still applies");
        assert!(!ig.is_ignored(Path::new("app/secret.key"), false), "a .protonignore beats a .gitignore");
        assert!(ig.is_ignored(Path::new("skip/inner/a.txt"), false), "nothing comes back from an ignored folder");
        assert!(!ig.proton.contains_key(Path::new("skip")));
        assert!(!ig.is_ignored(&Path::new("app").join(IGNORE_FILE), false), "the files themselves sync");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn nothing_is_ignored_without_the_file() {
        let dir = std::env::temp_dir().join(format!("kpdrive-noignore-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let ig = Ignores::load(&dir);
        assert!(!ig.is_ignored(Path::new("a.tmp"), false));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_files_and_folders_that_sync_count() {
        let dir = std::env::temp_dir().join(format!("kpdrive-synced-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("docs")).unwrap();
        fs::write(dir.join(IGNORE_FILE), "*.tmp\n").unwrap();
        fs::write(dir.join("a.txt"), "a").unwrap();
        fs::write(dir.join("scratch.tmp"), "no").unwrap();
        fs::write(dir.join(format!(".a.txt{PART_SUFFIX}")), "half").unwrap();
        std::os::unix::fs::symlink(dir.join("a.txt"), dir.join("link.txt")).unwrap();
        let ignores = Ignores::load(&dir);
        let mut kept: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter_map(|item| synced(&ignores, Path::new(""), &item.file_name(), &item.metadata().unwrap()).map(|(name, _)| name.to_owned()))
            .collect();
        kept.sort();
        assert_eq!(kept, [IGNORE_FILE, "a.txt", "docs"]);

        // A link is not something sync will ever track, so it must not read
        // as a change waiting to be pushed on every sweep.
        let mut state = State { root: dir.clone(), ..Default::default() };
        for (id, name) in [("1", IGNORE_FILE), ("2", "a.txt"), ("3", "docs")] {
            let meta = fs::metadata(dir.join(name)).unwrap();
            state.nodes.insert(id.into(), Entry { path: name.into(), is_folder: meta.is_dir(), revision: None, mtime: mtime_of(&meta), size: meta.len() });
        }
        assert!(!local_changed(&state, &ignores));
        fs::write(dir.join("new.txt"), "new").unwrap();
        assert!(local_changed(&state, &ignores));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn names() {
        assert_eq!(safe_name("a.txt"), Some("a.txt"));
        for bad in ["", ".", "..", "a/b", "x\0"] {
            assert!(safe_name(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn contents_comparison() {
        let dir = std::env::temp_dir().join(format!("kpdrive-eq-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (a, b, c, d) = (dir.join("a"), dir.join("b"), dir.join("c"), dir.join("d"));
        let big = vec![7u8; 200 * 1024];
        fs::write(&a, &big).unwrap();
        fs::write(&b, &big).unwrap();
        let mut differs = big.clone();
        differs[150 * 1024] = 8;
        fs::write(&c, &differs).unwrap();
        fs::write(&d, b"short").unwrap();
        assert!(same_contents(&a, &b).unwrap());
        assert!(!same_contents(&a, &c).unwrap(), "differs past the first chunk");
        assert!(!same_contents(&a, &d).unwrap(), "different lengths");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn conflict_copy_names() {
        let dir = std::env::temp_dir().join(format!("kpdrive-conflict-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let f = dir.join("report.txt");
        let first = conflict_copy(&f, 1_700_000_000);
        assert_eq!(first.file_name().unwrap(), "report (conflict copy 2023-11-14 22-13-20).txt");
        assert_eq!(
            conflict_copy(&dir.join("notes"), 0).file_name().unwrap(),
            "notes (conflict copy 1970-01-01 00-00-00)"
        );
        // An existing copy is never overwritten.
        fs::write(&first, b"earlier").unwrap();
        assert_eq!(
            conflict_copy(&f, 1_700_000_000).file_name().unwrap(),
            "report (conflict copy 2023-11-14 22-13-20 2).txt"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn matches_only_untouched() {
        let dir = std::env::temp_dir().join(format!("kpdrive-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let f = dir.join("f");
        fs::write(&f, b"abc").unwrap();
        let file = fs::File::options().write(true).open(&f).unwrap();
        file.set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000)).unwrap();
        drop(file);
        let entry = Entry { path: "f".into(), is_folder: false, revision: None, mtime: 1_700_000_000, size: 3 };
        assert!(local_matches(&fs::metadata(&f).unwrap(), &entry));
        let state = State { root: dir.clone(), nodes: BTreeMap::from([("id".to_string(), entry.clone())]), ..State::default() };
        let ignores = Ignores::load(&dir);
        assert!(!local_changed(&state, &ignores));
        fs::write(&f, b"abcd").unwrap();
        assert!(!local_matches(&fs::metadata(&f).unwrap(), &entry));
        assert!(local_changed(&state, &ignores));
        fs::remove_dir_all(&dir).unwrap();
    }
}

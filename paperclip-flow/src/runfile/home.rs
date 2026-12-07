//! The run folders: `homes/<run_id>` holds the agent's own home and temp folder.

use crate::paperclip::path_id;
use std::{
    ffi::{CStr, CString},
    fs::{self, DirBuilder, File, OpenOptions},
    io,
    os::{
        fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd, RawFd},
        unix::{
            ffi::OsStrExt,
            fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
        },
    },
    path::{Path, PathBuf},
};

/// `homes`: one folder per run, with the agent's own home and temp folder.
pub fn homes(state: &Path) -> PathBuf {
    state.join("homes")
}

pub fn home(state: &Path, run_id: &str) -> io::Result<PathBuf> {
    Ok(homes(state).join(path_id(run_id)?))
}

/// The agent's copy of the trusted clone in a run folder, its work folder.
pub fn home_copy(home: &Path) -> PathBuf {
    home.join("work")
}

/// The agent's own home in a run folder.
pub fn agent_home(home: &Path) -> PathBuf {
    home.join("home")
}

/// The agent's temp folder in a run folder.
pub fn agent_tmp(home: &Path) -> PathBuf {
    home.join("tmp")
}

/// The three folders of a run folder that the agent user may change: its work folder, home and
/// temp folder. The agent side empties them before the owner removes the run folder.
pub fn agent_folders(home: &Path) -> [PathBuf; 3] {
    [home_copy(home), agent_home(home), agent_tmp(home)]
}

/// Whether an agent folder of the run folder holds an entry of another user than this process's,
/// such as one that the agent user made. A folder that cannot be read counts as one: the agent
/// user may have closed it. Nothing is followed through a link.
pub fn holds_entry_of_others(home: &Path) -> io::Result<bool> {
    // SAFETY: geteuid has no arguments and changes nothing.
    let me = unsafe { libc::geteuid() };
    let mut folders = Vec::from(agent_folders(home));

    while let Some(folder) = folders.pop() {
        let entries = match fs::read_dir(&folder) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return Ok(true),
            entries => entries?,
        };
        for entry in entries {
            let entry = entry?;
            // DirEntry::metadata does not follow a link.
            let meta = match entry.metadata() {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                meta => meta?,
            };
            if meta.uid() != me {
                return Ok(true);
            }
            if meta.is_dir() {
                folders.push(entry.path());
            }
        }
    }
    Ok(false)
}

/// The run's box marker: an empty file in the run folder, outside every folder that the agent
/// may change. Only this run's agent profile may read it, so whether a process may read it tells
/// the processes of this run's box apart from every other process (group::stop_boxed).
pub fn box_marker(home: &Path) -> PathBuf {
    home.join("box-marker")
}

/// Make a new run folder with its box marker and hold it: flow-watchdog does not remove a held
/// folder, so a wrapper can fill it before it takes a lock or records its run. A folder that
/// exists already is another start's and is an error.
pub fn make_home(path: &Path) -> io::Result<File> {
    if let Some(homes) = path.parent() {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(homes)?;
    }
    DirBuilder::new().mode(0o700).create(path)?;
    let folder = File::open(path)?;
    folder.lock()?;
    new_file(&box_marker(path))?;
    Ok(folder)
}

/// A new file that only the owner may read and write, never opened through a link.
pub fn new_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
}

/// Whether a live wrapper may hold the run folder. A folder that cannot be opened or locked
/// for a reason other than its absence counts as held, so no sweep removes it under a live run.
pub fn home_is_held(path: &Path) -> bool {
    match File::open(path) {
        Ok(folder) => !matches!(folder.try_lock(), Ok(())),
        Err(error) => error.kind() != io::ErrorKind::NotFound,
    }
}

/// The agent's processes may add entries while a pass runs, so the removal tries this often.
const REMOVE_PASSES: u32 = 3;

/// Remove a run folder. A process that the agent left behind may still swap a folder in it for a
/// link, so each step works on one name in an open folder and never follows a link; a link is
/// removed itself. The agent may have made entries read-only, unreadable, user-immutable
/// (`chflags uchg`) or undeletable by an ACL (`chmod +a`), so each entry loses its flags and its
/// ACL and gets owner rights first (a file with a second name only on the agent pass, see
/// `unlock`). The agent also sets the depth, so the walk holds one open folder at a time and
/// keeps the rest of its path in memory. A missing folder is removed.
pub fn remove_home(path: &Path) -> io::Result<()> {
    remove(path, Pass::Owner)
}

/// Remove everything in a folder of the run folder, and keep the folder itself: the agent side's
/// pass (agent_user::remove), which may not remove the folders that the owner made. A missing
/// folder counts as empty.
pub fn empty_folder(path: &Path) -> io::Result<()> {
    remove(path, Pass::Agent)
}

/// Who removes: the owner removes the whole run folder; the agent user empties its folders,
/// which it keeps.
#[derive(Clone, Copy, PartialEq)]
enum Pass {
    Owner,
    Agent,
}

fn remove(path: &Path, pass: Pass) -> io::Result<()> {
    let path = CString::new(path.as_os_str().as_bytes())?;

    let mut passes = REMOVE_PASSES;
    loop {
        match remove_pass(&path, pass) {
            Err(error) if error.raw_os_error() == Some(libc::ENOTEMPTY) && passes > 1 => {
                passes -= 1
            }
            removed => return removed,
        }
    }
}

/// One folder on the walk's path: its name in its parent, its identity, and some of the names in
/// it that are still to be removed.
struct Level {
    name: CString,
    id: (libc::dev_t, libc::ino_t),
    left: Vec<CString>,
}

/// The most names that the walk keeps in memory. The agent sets how many entries a folder has,
/// so the walk reads a folder in batches, and only the folder that it works in holds a batch; a
/// folder that it comes back to is read again.
const BATCH: usize = 256;

fn remove_pass(path: &CStr, pass: Pass) -> io::Result<()> {
    let mut dir = match open_dir(libc::AT_FDCWD, path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        top => top?,
    };
    let mut levels = vec![Level {
        name: path.to_owned(),
        id: id(&dir)?,
        left: Vec::new(),
    }];

    while let Some(mut level) = levels.pop() {
        if level.left.is_empty() {
            level.left = names(&dir)?;
        }

        if let Some(name) = level.left.pop() {
            let Some(folder) = open_entry(dir.as_raw_fd(), &name, pass)? else {
                levels.push(level);
                continue;
            };

            // Go down into the folder, and read this one again when the walk comes back.
            level.left.clear();
            levels.push(level);
            levels.push(Level {
                name,
                id: id(&folder)?,
                left: Vec::new(),
            });
            dir = folder;
            continue;
        }

        // The folder is empty: go up to its parent, which must still be the folder that the walk
        // came down from, and remove it there.
        let Some(parent) = levels.last() else { break };
        dir = open_dir(dir.as_raw_fd(), c"..")?;
        if id(&dir)? != parent.id {
            return Err(io::Error::other(
                "a folder moved during the run folder removal",
            ));
        }
        remove_folder(dir.as_raw_fd(), &level.name)?;
    }

    drop(dir);
    if pass == Pass::Agent {
        return Ok(());
    }
    // SAFETY: path is a NUL-terminated string.
    check(unsafe { libc::rmdir(path.as_ptr()) })
}

/// Make one entry of the open folder `dir` removable, and remove it unless it is a folder, which
/// is returned open. An entry that is gone already counts as removed.
fn open_entry(dir: RawFd, name: &CStr, pass: Pass) -> io::Result<Option<OwnedFd>> {
    let opened = unlock(dir, name, pass).and_then(|()| match open_dir(dir, name) {
        // A file, or a link, which O_NOFOLLOW refuses to open.
        Err(error) if matches!(error.raw_os_error(), Some(libc::ENOTDIR | libc::ELOOP)) => {
            unlink(dir, name, 0).map(|()| None)
        }
        folder => folder.map(Some),
    });
    match opened {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        opened => opened,
    }
}

fn remove_folder(dir: RawFd, name: &CStr) -> io::Result<()> {
    // The folder may have been swapped for a link since it was opened.
    let removed = match unlink(dir, name, libc::AT_REMOVEDIR) {
        Err(error) if error.raw_os_error() == Some(libc::ENOTDIR) => unlink(dir, name, 0),
        removed => removed,
    };
    match removed {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        removed => removed,
    }
}

/// Clear the file flags and the ACL of one entry and give it owner rights, all without following
/// a link. An entry of the other user (the owner's or the agent user's, Phase 1c) refuses this
/// with EPERM and is left as it is: the folder's rights decide whether the unlink after it may
/// remove it, and a real refusal shows there.
///
/// A file with more than one hard link may share its inode with a name outside this folder, such
/// as an owner file that the agent linked here, so it is left unchanged and only its name here is
/// removed. Only the agent pass changes such a file, and only its own: the agent may give its own
/// file a second name and make it immutable, which would else stop both passes. A process that
/// the agent left could still swap in such a link after the check; the sweep before each removal
/// stops those processes.
fn unlock(dir: RawFd, name: &CStr, pass: Pass) -> io::Result<()> {
    let entry = stat_at(dir, name)?;
    // SAFETY: geteuid has no arguments and changes nothing.
    let others = entry.st_uid != unsafe { libc::geteuid() };
    let linked = entry.st_mode & libc::S_IFMT != libc::S_IFDIR && entry.st_nlink > 1;
    if linked && (pass == Pass::Owner || others) {
        return Ok(());
    }

    match unlock_own(dir, name) {
        Err(error) if error.raw_os_error() == Some(libc::EPERM) && others => Ok(()),
        unlocked => unlocked,
    }
}

/// The status of the entry `name` of the open folder `dir`, not of a link's target.
fn stat_at(dir: RawFd, name: &CStr) -> io::Result<libc::stat> {
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: name is a NUL-terminated string, and fstatat fills the whole stat on success.
    check(unsafe {
        libc::fstatat(
            dir,
            name.as_ptr(),
            stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    })?;
    // SAFETY: fstatat succeeded.
    Ok(unsafe { stat.assume_init() })
}

fn unlock_own(dir: RawFd, name: &CStr) -> io::Result<()> {
    let mut flags: u32 = 0;
    unless_replaced(set_attr(dir, name, libc::ATTR_CMN_FLAGS, &mut flags))?;
    unless_replaced(set_attr(
        dir,
        name,
        libc::ATTR_CMN_EXTENDED_SECURITY,
        &mut NoAcl::new(),
    ))?;
    // SAFETY: name is a NUL-terminated string; the flag keeps a link's target unchanged.
    unless_replaced(check(unsafe {
        libc::fchmodat(dir, name.as_ptr(), 0o700, libc::AT_SYMLINK_NOFOLLOW)
    }))
}

/// setattrlistat and fchmodat fail with EINVAL when another process removes or replaces the entry
/// during the call. The steps after them work on what is there now, and a real refusal shows there.
fn unless_replaced(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(error) if error.raw_os_error() == Some(libc::EINVAL) => Ok(()),
        result => result,
    }
}

fn id(folder: &OwnedFd) -> io::Result<(libc::dev_t, libc::ino_t)> {
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: folder is open, and fstat fills the whole stat on success.
    check(unsafe { libc::fstat(folder.as_raw_fd(), stat.as_mut_ptr()) })?;
    // SAFETY: fstat succeeded.
    let stat = unsafe { stat.assume_init() };
    Ok((stat.st_dev, stat.st_ino))
}

fn check(result: libc::c_int) -> io::Result<()> {
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn open_dir(dir: RawFd, name: &CStr) -> io::Result<OwnedFd> {
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: name is a NUL-terminated string.
    let fd = unsafe { libc::openat(dir, name.as_ptr(), flags) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a new descriptor that nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// setattrlistat's value for "no ACL": a `kauth_filesec` whose entry count is
/// `KAUTH_FILESEC_NOACL`, after the reference to it. sys/kauth.h keeps both numbers from user
/// programs; `chmod -N` sets the same value.
#[repr(C)]
struct NoAcl {
    reference: libc::attrreference_t,
    magic: u32,
    owner: [u8; 16],
    group: [u8; 16],
    entry_count: u32,
    acl_flags: u32,
}

impl NoAcl {
    const KAUTH_FILESEC_MAGIC: u32 = 0x012c_c16d;
    const KAUTH_FILESEC_NOACL: u32 = u32::MAX;

    fn new() -> Self {
        let reference = size_of::<libc::attrreference_t>();
        Self {
            reference: libc::attrreference_t {
                attr_dataoffset: reference as i32,
                attr_length: (size_of::<Self>() - reference) as u32,
            },
            magic: Self::KAUTH_FILESEC_MAGIC,
            owner: [0; 16],
            group: [0; 16],
            entry_count: Self::KAUTH_FILESEC_NOACL,
            acl_flags: 0,
        }
    }
}

/// Set one common attribute of one entry, not of a link's target. macOS has no `fchflagsat`
/// before macOS 27 and no ACL call that takes a folder descriptor, so this uses setattrlistat
/// with FSOPT_NOFOLLOW.
fn set_attr<T>(
    dir: RawFd,
    name: &CStr,
    attribute: libc::attrgroup_t,
    value: &mut T,
) -> io::Result<()> {
    let mut list = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: attribute,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };

    // SAFETY: list names one attribute, and value is a writable value of that attribute's form.
    check(unsafe {
        libc::setattrlistat(
            dir,
            name.as_ptr(),
            (&raw mut list).cast(),
            (value as *mut T).cast(),
            size_of::<T>(),
            libc::FSOPT_NOFOLLOW,
        )
    })
}

fn unlink(dir: RawFd, name: &CStr, flags: libc::c_int) -> io::Result<()> {
    // SAFETY: name is a NUL-terminated string; unlinkat never follows its last part.
    check(unsafe { libc::unlinkat(dir, name.as_ptr(), flags) })
}

/// At most BATCH names in the open folder `dir`, without `.` and `..`, from its start.
fn names(dir: &OwnedFd) -> io::Result<Vec<CString>> {
    // fdopendir takes over the descriptor that it gets, so it gets a copy.
    let copy = dir.try_clone()?.into_raw_fd();
    // SAFETY: copy is an open folder descriptor that only this stream owns from here.
    let stream = unsafe { libc::fdopendir(copy) };
    if stream.is_null() {
        let error = io::Error::last_os_error();
        // SAFETY: fdopendir failed, so copy is still ours to close.
        unsafe { libc::close(copy) };
        return Err(error);
    }
    // The copy shares its read position with `dir`, which an earlier read moved.
    // SAFETY: stream is open.
    unsafe { libc::rewinddir(stream) };

    let mut names = Vec::new();
    let read = loop {
        if names.len() >= BATCH {
            break Ok(names);
        }

        // readdir returns null at the end and on an error; only an error sets errno.
        // SAFETY: __error returns this thread's errno, and stream is open.
        let entry = unsafe {
            *libc::__error() = 0;
            libc::readdir(stream)
        };

        if entry.is_null() {
            break match io::Error::last_os_error() {
                error if error.raw_os_error() == Some(0) => Ok(names),
                error => Err(error),
            };
        }

        // SAFETY: readdir returned an entry whose name is NUL-terminated.
        let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
        if name != c"." && name != c".." {
            names.push(name.to_owned());
        }
    };
    // SAFETY: stream is open, and nothing uses it after this.
    unsafe { libc::closedir(stream) };
    read
}

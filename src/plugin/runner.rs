use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

#[cfg(target_os = "linux")]
use sha2::{Digest, Sha256};
#[cfg(target_os = "linux")]
use std::{
    fs::{self, File, Metadata},
    os::unix::fs::MetadataExt,
    path::Component,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Invocation {
    Captured,
    Interactive,
}

pub(crate) trait NativeRunner {
    fn is_terminal(&self) -> bool;

    fn run(&mut self, args: &[&str], invocation: Invocation) -> io::Result<Output>;
}

pub(crate) struct SystemRunner {
    path: PathBuf,
    source: PathBuf,
    project_root: PathBuf,
    explicitly_approved: bool,
    identity: BinaryIdentity,
}

#[derive(Debug, PartialEq, Eq)]
struct BinaryIdentity {
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    size: u64,
    modified: std::time::SystemTime,
    sha256: [u8; 32],
}

impl SystemRunner {
    /// The caller must obtain the approved path and digest outside project control.
    pub(crate) fn resolve(
        binary: &str,
        project_root: &Path,
        approved_path: Option<&Path>,
        approved_sha256: Option<[u8; 32]>,
    ) -> io::Result<Self> {
        const BINARIES: &[&str] = &[
            "claude",
            "codex",
            "gemini",
            "agy",
            "copilot",
            "cursor-agent",
        ];
        if !BINARIES.contains(&binary) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unknown native agent binary",
            ));
        }
        if approved_path.is_some_and(|path| !path.is_absolute()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "approved executable path must be absolute",
            ));
        }
        if !cfg!(target_os = "linux") {
            return Err(unsupported_platform());
        }

        let project_root = project_root.canonicalize()?;
        let explicitly_approved = approved_path.is_some();
        let verify = |source: PathBuf| {
            let (path, identity) =
                verify_binary(&source, &project_root, approved_sha256, explicitly_approved)?;
            Ok(Self {
                path,
                source,
                project_root: project_root.clone(),
                explicitly_approved,
                identity,
            })
        };
        if let Some(path) = approved_path {
            return verify(path.to_owned());
        }
        for dir in ["/usr/bin", "/bin", "/usr/local/bin"] {
            match verify(Path::new(dir).join(binary)) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                result => return result,
            }
        }
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            "native agent binary is unavailable in system locations",
        ))
    }
}

impl NativeRunner for SystemRunner {
    fn is_terminal(&self) -> bool {
        io::stdin().is_terminal() && io::stdout().is_terminal()
    }

    fn run(&mut self, args: &[&str], invocation: Invocation) -> io::Result<Output> {
        validate_args(args, invocation, self.is_terminal())?;
        let (path, identity) = verify_binary(
            &self.source,
            &self.project_root,
            Some(self.identity.sha256),
            self.explicitly_approved,
        )?;
        if path != self.path || identity != self.identity {
            return Err(untrusted("native executable changed since approval"));
        }
        #[cfg(target_os = "linux")]
        let child_path = build_child_path(
            &[Path::new("/usr/bin"), Path::new("/bin")],
            &[Path::new("/usr/local/bin")],
            &self.project_root,
        )?;
        #[cfg(not(target_os = "linux"))]
        let child_path = "/usr/bin:/bin:/usr/local/bin";

        // Pathname-based execution leaves a race after the final identity check.
        let mut command = Command::new(&self.path);
        command.args(args).env("PATH", child_path);
        match invocation {
            Invocation::Captured => command.stdin(Stdio::null()).output(),
            Invocation::Interactive => Ok(Output {
                status: command.status()?,
                stdout: Vec::new(),
                stderr: Vec::new(),
            }),
        }
    }
}

fn untrusted(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, reason)
}

fn unsupported_platform() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "native executable trust is unavailable on this platform",
    )
}

#[cfg(target_os = "linux")]
fn verify_binary(
    source: &Path,
    project_root: &Path,
    approved_sha256: Option<[u8; 32]>,
    explicitly_approved: bool,
) -> io::Result<(PathBuf, BinaryIdentity)> {
    let canonical = source.canonicalize()?;
    if source.starts_with(project_root) || canonical.starts_with(project_root) {
        return Err(untrusted("native executable path enters the project"));
    }
    let owner = if explicitly_approved {
        effective_uid()
    } else {
        None
    };
    let (path, metadata) = trusted_path(source, project_root, owner)?;
    if path != canonical {
        return Err(untrusted(
            "native executable path changed during verification",
        ));
    }
    if !metadata.is_file() || metadata.mode() & 0o111 == 0 {
        return Err(untrusted(
            "native executable must be a regular executable file",
        ));
    }
    let approved = approved_sha256
        .ok_or_else(|| untrusted("native executable requires an approved SHA-256 digest"))?;
    let snapshot = |metadata: &Metadata| {
        Ok::<_, io::Error>(BinaryIdentity {
            device: metadata.dev(),
            inode: metadata.ino(),
            size: metadata.len(),
            modified: metadata.modified()?,
            sha256: approved,
        })
    };
    let identity = snapshot(&metadata)?;
    let unchanged = |current: Metadata| {
        Ok::<_, io::Error>(
            current.uid() == metadata.uid()
                && current.mode() == metadata.mode()
                && snapshot(&current)? == identity,
        )
    };
    let mut file = File::open(&path)?;
    if !unchanged(file.metadata()?)? {
        return Err(untrusted("native executable changed before hashing"));
    }
    let mut hasher = Sha256::new();
    io::copy(&mut file, &mut hasher)?;
    let digest: [u8; 32] = hasher.finalize().into();
    if digest != approved {
        return Err(untrusted(
            "native executable SHA-256 does not match approval",
        ));
    }
    if !unchanged(file.metadata()?)?
        || !unchanged(fs::symlink_metadata(&path)?)?
        || source.canonicalize()? != path
    {
        return Err(untrusted("native executable changed during verification"));
    }
    Ok((path, identity))
}

#[cfg(target_os = "linux")]
fn effective_uid() -> Option<u32> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    let ids = status.lines().find_map(|line| line.strip_prefix("Uid:"))?;
    ids.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(target_os = "linux")]
pub(crate) fn build_child_path(
    required_dirs: &[&Path],
    optional_dirs: &[&Path],
    project_root: &Path,
) -> io::Result<String> {
    let mut entries = Vec::with_capacity(required_dirs.len() + optional_dirs.len());
    for dir in required_dirs {
        let (_, metadata) = trusted_path(dir, project_root, None)?;
        if !metadata.is_dir() {
            return Err(untrusted("native PATH entry must be a directory"));
        }
        entries.push(dir.to_string_lossy().into_owned());
    }
    for dir in optional_dirs {
        if let Ok((_, metadata)) = trusted_path(dir, project_root, None) {
            if metadata.is_dir() {
                entries.push(dir.to_string_lossy().into_owned());
            }
        }
    }
    Ok(entries.join(":"))
}

#[cfg(target_os = "linux")]
fn trusted_path(
    source: &Path,
    project_root: &Path,
    owner: Option<u32>,
) -> io::Result<(PathBuf, Metadata)> {
    let mut path = source.to_owned();
    // Walk both the original path and each link target so intermediate directories
    // cannot disappear from the trust checks when the final path is canonicalized.
    'resolve: for _ in 0..=40 {
        let mut checked = PathBuf::new();
        let mut components = path.components();
        while let Some(component) = components.next() {
            if component == Component::ParentDir {
                checked.pop();
                continue;
            }
            checked.push(component);
            if checked.starts_with(project_root) {
                return Err(untrusted("native executable path enters the project"));
            }
            let metadata = fs::symlink_metadata(&checked)?;
            if metadata.uid() != 0 && Some(metadata.uid()) != owner {
                return Err(untrusted("native executable path has an untrusted owner"));
            }
            if metadata.is_symlink() {
                let target = fs::read_link(&checked)?;
                checked.pop();
                checked.push(target);
                checked.extend(components);
                path = checked;
                continue 'resolve;
            }
            if metadata.mode() & 0o022 != 0 {
                return Err(untrusted(
                    "native executable path is group- or world-writable",
                ));
            }
            if components.as_path().as_os_str().is_empty() {
                return Ok((checked, metadata));
            }
            if !metadata.is_dir() {
                return Err(untrusted("native executable ancestor must be a directory"));
            }
        }
        return Err(untrusted(
            "native executable must be a regular executable file",
        ));
    }
    Err(untrusted("native executable has too many symbolic links"))
}

#[cfg(not(target_os = "linux"))]
fn verify_binary(
    _: &Path,
    _: &Path,
    _: Option<[u8; 32]>,
    _: bool,
) -> io::Result<(PathBuf, BinaryIdentity)> {
    Err(unsupported_platform())
}

fn validate_args(args: &[&str], invocation: Invocation, terminal: bool) -> io::Result<()> {
    for arg in args {
        let flag = arg.split('=').next().unwrap();
        let short_consent = flag
            .strip_prefix('-')
            .is_some_and(|options| !options.starts_with('-') && options.contains('y'));
        if matches!(flag, "--consent" | "--yes" | "--accept-command") || short_consent {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "native consent bypass flags are forbidden",
            ));
        }
    }
    if invocation == Invocation::Interactive && !terminal {
        return Err(untrusted(
            "manual-action-required: native consent requires a terminal",
        ));
    }
    Ok(())
}

pub(crate) fn validate_identifier(value: &str) -> io::Result<()> {
    if value.is_empty() || value.starts_with('-') || value.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid native identifier",
        ));
    }
    Ok(())
}

#[cfg(test)]
#[derive(Default)]
pub(crate) struct FakeRunner {
    pub(crate) terminal: bool,
    pub(crate) calls: Vec<(Vec<String>, Invocation)>,
    pub(crate) responses: std::collections::VecDeque<io::Result<Output>>,
}

#[cfg(test)]
impl NativeRunner for FakeRunner {
    fn is_terminal(&self) -> bool {
        self.terminal
    }

    fn run(&mut self, args: &[&str], invocation: Invocation) -> io::Result<Output> {
        validate_args(args, invocation, self.is_terminal())?;
        self.calls.push((
            args.iter().map(|arg| (*arg).to_owned()).collect(),
            invocation,
        ));
        self.responses
            .pop_front()
            .unwrap_or_else(|| Err(io::Error::other("unexpected fake native invocation")))
    }
}

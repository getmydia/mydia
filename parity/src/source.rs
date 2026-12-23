//! Reads the mydia repository through `git`, never through its working tree.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::surfaces::SourceFile;

/// A mydia checkout pinned to one commit.
pub struct Source {
    repo: PathBuf,
    commit: String,
}

impl Source {
    /// Open `repo` at `commit`, failing if the commit does not exist.
    pub fn open(repo: &Path, commit: &str) -> Result<Self> {
        let source = Self {
            repo: repo.to_path_buf(),
            commit: commit.to_owned(),
        };
        let resolved = source
            .git(&["rev-parse", "--verify", &format!("{commit}^{{commit}}")])
            .with_context(|| format!("commit {commit} not found in {}", repo.display()))?;
        let resolved = String::from_utf8_lossy(&resolved).trim().to_owned();
        Ok(Self {
            commit: resolved,
            ..source
        })
    }

    /// The full commit hash the source is pinned to.
    pub fn commit(&self) -> &str {
        &self.commit
    }

    /// File content at the pinned commit.
    pub fn read(&self, path: &str) -> Result<String> {
        let bytes = self.git(&["show", &format!("{}:{path}", self.commit)])?;
        String::from_utf8(bytes).with_context(|| format!("{path} is not UTF-8"))
    }

    /// Paths (files only) directly inside `dir`, or recursively when `recursive`.
    pub fn list(&self, dir: &str, recursive: bool) -> Result<Vec<String>> {
        let dir = format!("{}/", dir.trim_end_matches('/'));
        let mut args = vec!["ls-tree", "--name-only"];
        if recursive {
            args.push("-r");
        }
        args.extend([self.commit.as_str(), dir.as_str()]);
        let out = self.git(&args)?;
        Ok(String::from_utf8_lossy(&out)
            .lines()
            .filter(|p| Path::new(p).extension().is_some_and(|e| e == "ex"))
            .map(str::to_owned)
            .collect())
    }

    /// Read every `.ex` file listed by [`Source::list`].
    pub fn read_all(&self, dir: &str, recursive: bool) -> Result<Vec<SourceFile>> {
        self.list(dir, recursive)?
            .into_iter()
            .map(|path| {
                let text = self.read(&path)?;
                Ok(SourceFile { path, text })
            })
            .collect()
    }

    /// Files under `dir` containing the literal `needle` (a cheap pre-filter).
    pub fn grep_files(&self, needle: &str, dir: &str) -> Result<Vec<SourceFile>> {
        let prefix = format!("{}:", self.commit);
        let output = self.run(&["grep", "-l", "-F", "-e", needle, &self.commit, "--", dir])?;
        // `git grep` exits 1 when nothing matches; anything else non-zero is an error.
        let out = if output.status.code() == Some(1) {
            Vec::new()
        } else {
            Self::checked(&["grep", needle], output)?
        };
        String::from_utf8_lossy(&out)
            .lines()
            .filter_map(|l| l.strip_prefix(&prefix))
            .filter(|p| Path::new(p).extension().is_some_and(|e| e == "ex"))
            .map(|path| {
                Ok(SourceFile {
                    path: path.to_owned(),
                    text: self.read(path)?,
                })
            })
            .collect()
    }

    fn git(&self, args: &[&str]) -> Result<Vec<u8>> {
        let output = self.run(args)?;
        Self::checked(args, output)
    }

    fn run(&self, args: &[&str]) -> Result<std::process::Output> {
        Command::new("git")
            .arg("-C")
            .arg(&self.repo)
            .args(args)
            .output()
            .context("running git")
    }

    fn checked(args: &[&str], output: std::process::Output) -> Result<Vec<u8>> {
        if !output.status.success() {
            bail!(
                "git {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(output.stdout)
    }
}

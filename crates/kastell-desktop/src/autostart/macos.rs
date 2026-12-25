//! The launch agent in `~/Library/LaunchAgents`.

use std::path::{Path, PathBuf};

use super::{FLAG, Problem, read, remove};
use crate::settings_file::write_safely;

pub struct Agent {
    pub folder: PathBuf,
    /// The copy of Kastell that runs now.
    pub program: PathBuf,
}

impl Agent {
    fn label() -> String {
        format!("{}.autostart", crate::IDENTIFIER)
    }

    fn path(&self) -> PathBuf {
        self.folder.join(format!("{}.plist", Self::label()))
    }

    fn written_program(&self) -> Result<Option<PathBuf>, Problem> {
        Ok(read(&self.path())?.as_deref().and_then(program))
    }

    pub fn is_on(&self) -> Result<bool, Problem> {
        Ok(self.written_program()?.is_some_and(|program| program.exists()))
    }

    pub fn switch(&self, on: bool) -> Result<(), Problem> {
        if !on {
            return remove(&self.path());
        }
        std::fs::create_dir_all(&self.folder)?;
        Ok(write_safely(&self.path(), text(&self.program).as_bytes())?)
    }

    pub fn follow(&self) -> Result<(), Problem> {
        match self.written_program()? {
            Some(program) if !program.exists() => self.switch(true),
            _ => Ok(()),
        }
    }
}

/// `AbandonProcessGroup` keeps macOS from ending what Kastell leaves behind
/// when it quits, such as the helper that starts it again after an update.
fn text(program: &Path) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{}</string>
		<string>{FLAG}</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>ProcessType</key>
	<string>Interactive</string>
	<key>AbandonProcessGroup</key>
	<true/>
</dict>
</plist>
"#,
        Agent::label(),
        escape(&program.to_string_lossy()),
    )
}

/// The program an agent written by [`text`] starts.
fn program(text: &str) -> Option<PathBuf> {
    let (_, arguments) = text.split_once("<key>ProgramArguments</key>")?;
    let (_, first) = arguments.split_once("<string>")?;
    let (path, _) = first.split_once("</string>")?;
    Some(path.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&").into())
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(dir: &Path, name: &str) -> Agent {
        let program = dir.join(name);
        std::fs::write(&program, "").unwrap();
        Agent { folder: dir.join("LaunchAgents"), program }
    }

    #[test]
    fn is_switched_on_and_off() {
        let dir = tempfile::tempdir().unwrap();
        let agent = agent(dir.path(), "Mail & more");
        assert_eq!(agent.is_on(), Ok(false));
        agent.switch(true).unwrap();
        assert_eq!(agent.is_on(), Ok(true));
        assert_eq!(agent.written_program(), Ok(Some(agent.program.clone())));
        // macOS itself reads it.
        #[cfg(target_os = "macos")]
        assert!(std::process::Command::new("plutil").arg("-lint").arg(agent.path()).status().unwrap().success());
        agent.switch(false).unwrap();
        agent.switch(false).unwrap();
        assert_eq!(agent.is_on(), Ok(false));
    }

    #[test]
    fn follows_a_moved_app_only() {
        let dir = tempfile::tempdir().unwrap();
        let (old, new) = (agent(dir.path(), "old"), agent(dir.path(), "new"));
        new.follow().unwrap();
        assert_eq!(new.written_program(), Ok(None), "nobody asked for it");
        old.switch(true).unwrap();
        new.follow().unwrap();
        assert_eq!(new.written_program(), Ok(Some(old.program.clone())));
        std::fs::remove_file(&old.program).unwrap();
        assert_eq!(new.is_on(), Ok(false));
        new.follow().unwrap();
        assert_eq!(new.written_program(), Ok(Some(new.program.clone())));
    }
}

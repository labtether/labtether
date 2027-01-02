//! The app of the agent, made ready with the rest of an update. It is a program beside the
//! agent, or a folder of macOS that comes in an archive.

use labtether_release_trust::AgentFile;

use super::{Release, try_program};
use crate::{Checksums, Layout};

const NAME: &str = "app";
/// How much larger than its archive an app is at most.
const UNPACKED: u64 = 4;

/// The space that the download and what comes out of it need.
pub fn space(layout: &Layout, file: &AgentFile) -> u64 {
    let times = if layout.app_is_bundle() {
        1 + UNPACKED
    } else {
        1
    };
    file.size.saturating_mul(times)
}

pub async fn get(
    layout: &Layout,
    file: &AgentFile,
    version: &str,
    release: &mut impl Release,
) -> Result<(), String> {
    if layout.app_is_bundle() {
        return folder::get(layout, file, version, release).await;
    }
    let new = layout.new_app();
    super::get(file, &layout.part(), &new, release).await?;
    try_program(&new, NAME, version)
}

/// The app that is installed stays, or stays within reach of one step.
pub fn keep(layout: &Layout, file: &AgentFile) -> Result<Checksums, String> {
    if layout.app_is_bundle() {
        return folder::keep(layout);
    }
    let old_sha256 = super::keep(&layout.app(), &layout.previous_app(), &layout.part())?;
    Ok(Checksums {
        old_sha256,
        new_sha256: file.sha256.clone(),
    })
}

mod folder {
    use std::path::Path;

    use super::{AgentFile, Checksums, Layout, NAME, Release, try_program};
    use crate::bundle::program_in;
    use crate::{disk, unpack};

    pub async fn get(
        layout: &Layout,
        file: &AgentFile,
        version: &str,
        release: &mut impl Release,
    ) -> Result<(), String> {
        let app = layout.app();
        if !disk::is_one_disk(layout.folder(), &app).map_err(|err| disk::explain(&err, &app))? {
            return Err(format!(
                "{} is on another disk than the agent, so an update cannot replace it.",
                app.display()
            ));
        }
        let archive = layout.part();
        let other = layout.other_app();
        let mut download = release.open(file).await?;
        super::super::receive(&archive, file, &mut download).await?;
        unpack::app(&archive, &other)
            .and_then(|()| disk::remove(&archive))
            .map_err(|err| disk::explain(&err, &other))?;
        try_program(&program_in(&other), NAME, version)
    }

    /// Nothing moves before the exchange, so there is nothing to copy.
    pub fn keep(layout: &Layout) -> Result<Checksums, String> {
        let sum = |bundle: &Path| {
            let program = program_in(bundle);
            disk::sha256_of(&program).map_err(|err| disk::explain(&err, &program))
        };
        Ok(Checksums {
            old_sha256: sum(&layout.app())?,
            new_sha256: sum(&layout.other_app())?,
        })
    }
}

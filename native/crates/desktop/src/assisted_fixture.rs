use desktop_core::{AssistedProposalInput, AssistedProposalSource, CancelToken, assisted_unit_id};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::PathBuf,
    thread,
    time::Duration,
};

pub struct Fixture(pub PathBuf);

impl AssistedProposalSource for Fixture {
    fn label(&self) -> &str {
        "Local proposal fixture"
    }

    fn sends_content(&self) -> bool {
        false
    }

    fn propose(
        &self,
        input: &AssistedProposalInput,
        cancel: &CancelToken,
    ) -> Result<Vec<u8>, String> {
        let snapshot = input.snapshot_id.as_str();
        let ids = input
            .units
            .iter()
            .map(|unit| unit.id.clone())
            .collect::<Vec<_>>();
        if ids.is_empty()
            || !snapshot.bytes().all(|byte| byte.is_ascii_digit())
            || ids
                .iter()
                .enumerate()
                .any(|(position, id)| *id != assisted_unit_id(position))
        {
            return Err("Unexpected fixture proposal input.".into());
        }
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.0.join("requests.log"))
            .and_then(|mut file| writeln!(file, "{} {}", snapshot, ids.join(" ")))
            .map_err(|_| "Could not record the fixture request.")?;
        let mode = fs::read_to_string(self.0.join("mode"))
            .map_err(|_| "Could not read the fixture mode.")?;
        let commit = |title: &str, ids: &[String]| {
            let ids = ids
                .iter()
                .map(|id| format!(r#""{id}""#))
                .collect::<Vec<_>>()
                .join(",");
            format!(r#"{{"title":"{title}","changeIds":[{ids}]}}"#)
        };
        let valid = || {
            let mut groups = vec![commit("First proposed commit", &ids[..1])];
            if ids.len() > 1 {
                groups.push(commit("Second proposed commit", &ids[1..]));
            }
            groups.join(",")
        };
        let (snapshot, groups) = match mode.trim() {
            "valid" => (snapshot, valid()),
            "malformed" => return Ok(b"{".to_vec()),
            "stale" => ("obsolete", valid()),
            "duplicate" => (
                snapshot,
                format!(
                    "{},{}",
                    commit("First", &ids[..1]),
                    commit("Duplicate", &ids[..1])
                ),
            ),
            "incomplete" => (snapshot, commit("Incomplete", &ids[..1])),
            "wait" => {
                for _ in 0..400 {
                    if cancel.is_cancelled() {
                        fs::write(self.0.join("cancelled"), [])
                            .map_err(|_| "Could not record fixture cancellation.")?;
                        return Err("Proposal request cancelled.".into());
                    }
                    thread::sleep(Duration::from_millis(25));
                }
                return Err("The fixture proposal timed out.".into());
            }
            _ => return Err("Unknown fixture mode.".into()),
        };
        Ok(format!(
            r#"{{"result":{{"kind":"plan","snapshotId":"{snapshot}","commits":[{groups}]}}}}"#
        )
        .into_bytes())
    }
}

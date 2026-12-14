use super::*;
use anyhow::Context;

pub(super) trait Remote {
    fn identity(&self) -> Result<Account, Error>;
    fn read(&self) -> Result<metro_core::Library, Error>;
    fn write(&self, edit: &Edit) -> Result<(), Error>;
    fn manage(&self, action: &Manage) -> Result<Option<String>, Error>;
}
impl Remote for Youtube {
    fn identity(&self) -> Result<Account, Error> {
        self.account()
    }
    fn read(&self) -> Result<metro_core::Library, Error> {
        self.library()
    }
    fn write(&self, edit: &Edit) -> Result<(), Error> {
        self.apply(edit)
    }
    fn manage(&self, action: &Manage) -> Result<Option<String>, Error> {
        Youtube::manage(self, action)
    }
}

pub(super) fn manage_online(
    folder: &Path,
    user: &Account,
    client: &impl Remote,
    action: &Manage,
) -> Result<()> {
    ensure!(
        user != demo::local() && client.identity()? == *user,
        Error::Unauthorized
    );
    let mut store = Store::open(folder.join("library.sqlite3"))?;
    ensure!(
        store.view(user)?.edits.is_empty(),
        "Finish syncing pending edits first."
    );
    let mut latest = client.read()?;
    action
        .apply(&mut latest, "local:preflight")
        .map_err(anyhow::Error::msg)?;
    drop(latest);
    let created = client.manage(action).map_err(|e| match e {
        Error::Network | Error::Incomplete => {
            anyhow::anyhow!("Change unconfirmed. Refresh before trying again.")
        }
        other => other.into(),
    })?;
    let remote = client
        .read()
        .context("Change sent. Refresh to check the updated playlist.")?;
    let verified = match action {
        Manage::Create { .. } => remote
            .playlists
            .iter()
            .any(|p| Some(&p.id) == created.as_ref()),
        Manage::Delete { playlist } => remote.playlists.iter().all(|p| p.id != *playlist),
        Manage::Swap {
            playlist,
            first,
            second,
        } => remote.playlists.iter().any(|p| {
            p.id == *playlist
                && p.entries
                    .windows(2)
                    .any(|w| w[0].id == *second && w[1].id == *first)
        }),
    };
    store.refresh(user, remote)?;
    ensure!(
        verified,
        "Change sent but not confirmed yet. Refresh before retrying."
    );
    Ok(())
}

pub(super) fn sync(
    folder: &Path,
    user: &Account,
    client: &impl Remote,
    cancel: &AtomicBool,
) -> Result<()> {
    ensure!(
        user != demo::local() && client.identity()? == *user,
        Error::Unauthorized
    );
    let mut store = Store::open(folder.join("library.sqlite3"))?;
    // A complete snapshot is required even after a crash or lost HTTP response.
    let mut readback = true;
    while !cancel.load(Ordering::Acquire) {
        if readback {
            let remote = client.read()?;
            if cancel.load(Ordering::Acquire) {
                break;
            }
            store.refresh(user, remote)?;
        }
        let Some(item) = store.claim(user)? else {
            break;
        };
        if cancel.load(Ordering::Acquire) {
            break;
        }
        match client.write(&item.edit) {
            Err(Error::Rejected(reason)) => {
                store.reject(user, item.id, reason)?;
                readback = false;
            }
            Err(error) => return Err(error.into()),
            Ok(()) => readback = true,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use metro_core::{Entry, Library, Playlist};
    use std::cell::{Cell, RefCell};

    struct Mock {
        account: Account,
        state: RefCell<Library>,
        writes: Cell<usize>,
        lost_ack: Cell<bool>,
    }

    impl Remote for Mock {
        fn identity(&self) -> Result<Account, Error> {
            Ok(self.account.clone())
        }
        fn read(&self) -> Result<Library, Error> {
            Ok(self.state.borrow().clone())
        }
        fn write(&self, edit: &Edit) -> Result<(), Error> {
            self.writes.set(self.writes.get() + 1);
            let Edit::Like { track, liked } = edit else {
                return Err(Error::Incomplete);
            };
            let mut state = self.state.borrow_mut();
            state.liked.retain(|t| t.id != track.id);
            if *liked {
                state.liked.push(track.clone());
            }
            if self.lost_ack.replace(false) {
                return Err(Error::Network);
            }
            Ok(())
        }
        fn manage(&self, action: &Manage) -> Result<Option<String>, Error> {
            self.writes.set(self.writes.get() + 1);
            action
                .apply(&mut self.state.borrow_mut(), "new")
                .map_err(|_| Error::Incomplete)?;
            Ok(Some("new".into()))
        }
    }

    fn fixture() -> Result<(PathBuf, Mock)> {
        let folder = std::env::temp_dir().join(format!("metro-sync-{:032x}", fastrand::u128(..)));
        std::fs::create_dir(&folder)?;
        let track = Track {
            id: "same".into(),
            title: "Example".into(),
            ..Default::default()
        };
        let playlist = Playlist {
            id: "mix".into(),
            title: "Mix".into(),
            editable: true,
            entries: ["a", "b"]
                .into_iter()
                .map(|id| Entry {
                    id: id.into(),
                    track: track.clone(),
                })
                .collect(),
        };
        let remote = Mock {
            account: Account {
                id: "user".into(),
                channel: "channel".into(),
            },
            state: RefCell::new(Library {
                songs: vec![track],
                playlists: vec![playlist],
                ..Default::default()
            }),
            writes: Cell::new(0),
            lost_ack: Cell::new(false),
        };
        Ok((folder, remote))
    }
    fn cleanup(folder: PathBuf) -> Result<()> {
        std::fs::remove_file(folder.join("library.sqlite3"))?;
        std::fs::remove_dir(folder)?;
        Ok(())
    }

    #[test]
    fn wrong_channel_cannot_send_and_restart_reconciles_a_lost_ack() -> Result<()> {
        let (folder, mut remote) = fixture()?;
        let user = remote.account.clone();
        let cancelled = AtomicBool::new(false);
        let path = folder.join("library.sqlite3");
        sync(&folder, &user, &remote, &cancelled)?;
        let song = remote.read()?.songs[0].clone();
        Store::open(&path)?.apply(
            &user,
            Edit::Like {
                track: song,
                liked: true,
            },
        )?;
        remote.account.channel = "other".into();
        assert!(sync(&folder, &user, &remote, &cancelled).is_err());
        assert_eq!(remote.writes.get(), 0);
        remote.account = user.clone();
        remote.lost_ack.set(true);
        assert!(sync(&folder, &user, &remote, &cancelled).is_err());
        sync(&folder, &user, &remote, &cancelled)?;
        let view = Store::open(path)?.view(&user)?;
        assert_eq!(view.library.liked.len(), 1);
        assert!(view.edits.is_empty());
        assert_eq!(remote.writes.get(), 1);
        cleanup(folder)
    }

    #[test]
    fn online_playlist_changes_require_fresh_occurrence_ids_and_readback() -> Result<()> {
        let (folder, remote) = fixture()?;
        let user = &remote.account;
        let manage = |action| manage_online(&folder, user, &remote, &action);
        manage(Manage::Create {
            title: "Practice".into(),
        })?;
        let swap = Manage::Swap {
            playlist: "mix".into(),
            first: "a".into(),
            second: "b".into(),
        };
        manage(swap.clone())?;
        assert!(manage(swap).is_err());
        manage(Manage::Delete {
            playlist: "new".into(),
        })?;
        let view = Store::open(folder.join("library.sqlite3"))?.view(user)?;
        assert_eq!(view.library.playlists.len(), 1);
        assert_eq!(view.library.playlists[0].entries[0].id, "b");
        assert_eq!(remote.writes.get(), 3);
        cleanup(folder)
    }

    #[test]
    fn local_playlists_persist_without_network_or_pending_writes() -> Result<()> {
        let (folder, remote) = fixture()?;
        let user = demo::local();
        let path = folder.join("library.sqlite3");
        {
            let mut db = Store::open(&path)?;
            db.seed(user, remote.read()?)?;
            db.manage_local(
                user,
                &Manage::Create {
                    title: "New".into(),
                },
                "new",
            )?;
            db.manage_local(
                user,
                &Manage::Swap {
                    playlist: "mix".into(),
                    first: "a".into(),
                    second: "b".into(),
                },
                "",
            )?;
            db.manage_local(
                user,
                &Manage::Delete {
                    playlist: "new".into(),
                },
                "",
            )?;
        }
        let view = Store::open(&path)?.view(user)?;
        assert_eq!(view.library.playlists.len(), 1);
        assert_eq!(view.library.playlists[0].entries[0].id, "b");
        assert!(view.edits.is_empty());
        assert_eq!(remote.writes.get(), 0);
        cleanup(folder)
    }
}

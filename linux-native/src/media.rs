//! Opt-in policy for ONE explicitly configured MPRIS player. Never changes system
//! volume or playback routes. Never resumes playback automatically.
use crate::control::Shared;
use anyhow::{Result, bail};
use serde::Deserialize;
use std::{sync::Arc, time::Duration};
use tokio::sync::watch;
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub player: String,
    #[serde(default)]
    pub pause_on_removal: bool,
    #[serde(default)]
    pub duck_on_conversation: bool,
}
impl Config {
    pub fn validate(&self) -> Result<()> {
        if !self.player.starts_with("org.mpris.MediaPlayer2.") {
            bail!("media.player must name one org.mpris.MediaPlayer2.* service");
        }
        zbus::names::WellKnownName::try_from(self.player.as_str())?;
        Ok(())
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Observation {
    pub ears: Option<[bool; 2]>,
    pub conversation: Option<u8>,
}
impl From<&crate::settings::DeviceState> for Observation {
    fn from(s: &crate::settings::DeviceState) -> Self {
        let ears = s.ears.as_ref().and_then(|e| {
            if e.iter().any(|s| {
                !matches!(
                    s.as_str(),
                    "in-ear" | "out-of-ear" | "in-case" | "disconnected"
                )
            }) {
                None
            } else {
                Some([e[0] == "in-ear", e[1] == "in-ear"])
            }
        });
        Self {
            ears,
            conversation: s.conversation_level,
        }
    }
}
#[derive(Default)]
struct Policy {
    last_ears: Option<[bool; 2]>,
    ducking: bool,
}
#[derive(Default, Debug, PartialEq, Eq)]
struct Actions {
    pause: bool,
    duck: bool,
    restore: bool,
}
impl Policy {
    fn observe(&mut self, c: &Config, o: &Observation) -> Actions {
        let removed =
            matches!((self.last_ears,o.ears),(Some(old),Some([false,false])) if old[0]||old[1]);
        self.last_ears = o.ears;
        let want_duck = c.duck_on_conversation
            && o.ears != Some([false, false])
            && match o.conversation {
                Some(1 | 2) => true,
                Some(6 | 8 | 9) | None => false,
                _ => self.ducking,
            };
        let a = Actions {
            pause: c.pause_on_removal && removed,
            duck: want_duck && !self.ducking,
            restore: !want_duck && self.ducking,
        };
        self.ducking = want_duck;
        a
    }
}
struct Duck {
    owner: zbus::names::OwnedUniqueName,
    original: f64,
    applied: f64,
}
async fn player<'a>(
    bus: &'a zbus::Connection,
    owner: &'a zbus::names::OwnedUniqueName,
) -> Result<zbus::Proxy<'a>> {
    Ok(zbus::Proxy::new(
        bus,
        owner.as_str(),
        "/org/mpris/MediaPlayer2",
        "org.mpris.MediaPlayer2.Player",
    )
    .await?)
}
async fn restore(bus: &zbus::Connection, duck: &mut Option<Duck>) -> Result<()> {
    if let Some(d) = duck.as_ref() {
        // Target the same unique owner, never a new player with a recycled name.
        if !zbus::fdo::DBusProxy::new(bus)
            .await?
            .name_has_owner(d.owner.inner().into())
            .await?
        {
            *duck = None;
            return Ok(());
        }
        let p = player(bus, &d.owner).await?;
        let current: f64 = p.get_property("Volume").await?;
        if (current - d.applied).abs() < 0.000001 {
            p.set_property("Volume", d.original).await?;
        }
        *duck = None;
    }
    Ok(())
}
async fn apply(
    bus: &zbus::Connection,
    c: &Config,
    a: Actions,
    duck: &mut Option<Duck>,
) -> Result<()> {
    if a.restore {
        restore(bus, duck).await?;
    }
    if !a.pause && !a.duck {
        return Ok(());
    }
    let dbus = zbus::fdo::DBusProxy::new(bus).await?;
    let owner = dbus
        .get_name_owner(zbus::names::BusName::try_from(c.player.as_str())?)
        .await?;
    let p = player(bus, &owner).await?;
    let playing: String = p.get_property("PlaybackStatus").await?;
    if playing != "Playing" {
        return Ok(());
    }
    if a.pause {
        let can_pause: bool = p.get_property("CanPause").await?;
        if can_pause {
            p.call::<_, _, ()>("Pause", &()).await?;
        }
    }
    if a.duck && duck.is_none() {
        let volume: f64 = p.get_property("Volume").await?;
        if volume.is_finite() && volume > 0. && volume <= 1. {
            let applied = volume * 0.25;
            // Remember before the write: timeout can leave delivery uncertain.
            *duck = Some(Duck {
                owner: owner.clone(),
                original: volume,
                applied,
            });
            p.set_property("Volume", applied).await?;
        }
    }
    Ok(())
}
pub async fn run(
    config: Config,
    mut rx: watch::Receiver<Observation>,
    shared: Arc<Shared>,
) -> Result<()> {
    config.validate()?;
    let bus = zbus::Connection::session().await?;
    let mut policy = Policy::default();
    let mut duck = None;
    while rx.changed().await.is_ok() {
        let observation = rx.borrow_and_update().clone();
        let mut actions = policy.observe(&config, &observation);
        actions.restore |= !policy.ducking && duck.is_some();
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            apply(&bus, &config, actions, &mut duck),
        )
        .await;
        let error = match result {
            Ok(Ok(())) => String::new(),
            Ok(Err(e)) => e.to_string(),
            Err(_) => "Media player request timed out".into(),
        };
        shared
            .status
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .media_error = error;
    }
    tokio::time::timeout(Duration::from_secs(2), restore(&bus, &mut duck)).await??;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn intermediate_conversation_levels_do_not_restore_volume() {
        let c = Config {
            player: "org.mpris.MediaPlayer2.test".into(),
            pause_on_removal: false,
            duck_on_conversation: true,
        };
        let mut p = Policy::default();
        for level in [1, 2, 3, 4, 5, 7] {
            let a = p.observe(
                &c,
                &Observation {
                    ears: Some([true, true]),
                    conversation: Some(level),
                },
            );
            assert!(!a.restore);
            assert_eq!(a.duck, level == 1);
        }
        assert!(
            p.observe(
                &c,
                &Observation {
                    ears: Some([true, true]),
                    conversation: Some(6)
                }
            )
            .restore
        );
    }
    #[test]
    fn no_initial_pause_no_autoplay_and_conversation_restores() {
        let c = Config {
            player: "org.mpris.MediaPlayer2.test".into(),
            pause_on_removal: true,
            duck_on_conversation: true,
        };
        let mut p = Policy::default();
        assert_eq!(
            p.observe(
                &c,
                &Observation {
                    ears: Some([false, false]),
                    conversation: None
                }
            ),
            Actions::default()
        );
        p.observe(
            &c,
            &Observation {
                ears: Some([true, false]),
                conversation: Some(1),
            },
        );
        assert_eq!(
            p.observe(
                &c,
                &Observation {
                    ears: Some([false, false]),
                    conversation: Some(3)
                }
            ),
            Actions {
                pause: true,
                restore: true,
                duck: false
            }
        );
        assert_eq!(
            p.observe(
                &c,
                &Observation {
                    ears: Some([true, true]),
                    conversation: None
                }
            ),
            Actions::default()
        );
    }
}

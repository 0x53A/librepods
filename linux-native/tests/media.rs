//! Exercises opt-in MPRIS policy on a private bus with a synthetic player.
use linux_native::{
    control::Shared,
    media::{self, Config, Observation},
};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
#[derive(Default)]
struct State {
    volume: f64,
    pauses: usize,
    playing: bool,
    writes: usize,
}
struct Player(Arc<Mutex<State>>);
#[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
impl Player {
    #[zbus(property)]
    fn volume(&self) -> f64 {
        self.0.lock().unwrap().volume
    }
    #[zbus(property)]
    fn set_volume(&self, value: f64) {
        let mut s = self.0.lock().unwrap();
        s.volume = value;
        s.writes += 1;
    }
    #[zbus(property)]
    fn playback_status(&self) -> &str {
        if self.0.lock().unwrap().playing {
            "Playing"
        } else {
            "Paused"
        }
    }
    #[zbus(property)]
    fn can_pause(&self) -> bool {
        true
    }
    fn pause(&self) {
        let mut s = self.0.lock().unwrap();
        s.playing = false;
        s.pauses += 1;
    }
}
async fn until(state: &Mutex<State>, predicate: impl Fn(&State) -> bool) {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if predicate(&state.lock().unwrap()) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}
#[tokio::test]
#[ignore = "requires private session bus"]
async fn selected_player_duck_restore_manual_volume_and_pause() {
    assert_eq!(
        std::env::var("LIBREPODS_PRIVATE_BUS_TEST").as_deref(),
        Ok("1")
    );
    let state = Arc::new(Mutex::new(State {
        volume: 0.8,
        playing: true,
        ..Default::default()
    }));
    let player = zbus::connection::Builder::session()
        .name("org.mpris.MediaPlayer2.librepods_test")
        .serve_at("/org/mpris/MediaPlayer2", Player(state.clone()))
        .build()
        .await
        .unwrap();
    let shared = Arc::new(Shared::default());
    let (tx, rx) = tokio::sync::watch::channel(Observation::default());
    let config = Config {
        player: "org.mpris.MediaPlayer2.librepods_test".into(),
        pause_on_removal: true,
        duck_on_conversation: true,
    };
    let task = tokio::spawn(media::run(config, rx, shared));
    tx.send_replace(Observation {
        ears: Some([true, true]),
        conversation: Some(1),
    });
    until(&state, |s| s.writes == 1).await;
    assert!((state.lock().unwrap().volume - 0.2).abs() < 1e-6);
    // A manual volume change must survive the end of the conversation.
    state.lock().unwrap().volume = 0.6;
    tx.send_replace(Observation {
        ears: Some([true, true]),
        conversation: Some(9),
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!((state.lock().unwrap().volume - 0.6).abs() < 1e-6);
    tx.send_replace(Observation {
        ears: Some([true, true]),
        conversation: Some(1),
    });
    until(&state, |s| s.writes == 2).await;
    tx.send_replace(Observation {
        ears: Some([false, false]),
        conversation: Some(3),
    });
    until(&state, |s| s.pauses == 1).await;
    assert!((state.lock().unwrap().volume - 0.6).abs() < 1e-6);
    tx.send_replace(Observation {
        ears: Some([true, true]),
        conversation: None,
    });
    // If the player exits while ducked, a later instance must still work
    // and must never inherit the previous process's saved volume.
    assert!(!state.lock().unwrap().playing);
    state.lock().unwrap().playing = true;
    let conversation = |level| Observation {
        ears: Some([true, true]),
        conversation: Some(level),
    };
    tx.send_replace(conversation(1));
    until(&state, |s| s.writes == 4).await;
    player.close().await.unwrap();
    let replacement = Arc::new(Mutex::new(State {
        volume: 0.4,
        playing: true,
        ..Default::default()
    }));
    let _next = zbus::connection::Builder::session()
        .name("org.mpris.MediaPlayer2.librepods_test")
        .serve_at("/org/mpris/MediaPlayer2", Player(replacement.clone()))
        .build()
        .await
        .unwrap();
    tx.send_replace(conversation(9));
    tokio::time::sleep(Duration::from_millis(100)).await;
    tx.send_replace(conversation(1));
    until(&replacement, |s| s.writes == 1).await;
    assert!((replacement.lock().unwrap().volume - 0.1).abs() < 1e-6);
    drop(tx);
    task.await.unwrap().unwrap();
    assert!((replacement.lock().unwrap().volume - 0.4).abs() < 1e-6);
}

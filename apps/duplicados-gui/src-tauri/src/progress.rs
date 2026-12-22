//! Puente de progreso: `ProgressSink` del motor -> `Channel` de Tauri.
//!
//! El recorrido llama a `update` por cada archivo (miles de veces por
//! segundo); enviar cada uno saturaría el IPC y React. `Throttle`
//! deja pasar como mucho un evento cada `INTERVAL`, y `end` envía siempre el
//! último estado para que la barra termine exacta.

use std::time::{Duration, Instant};

use common_core::ProgressSink;
use serde::Serialize;
use tauri::ipc::Channel;

const INTERVAL: Duration = Duration::from_millis(100);

/// Evento que recibe el frontend: `{ event: "update", data: { done, ... } }`.
#[derive(Debug, Clone, Serialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "event",
    content = "data"
)]
pub enum ProgressEvent {
    /// Fase que empieza: `walk`, `partial`, `full` o `images`.
    Phase { name: &'static str },
    /// `total` en bytes si se conoce.
    Begin { total: Option<u64> },
    Update { done: u64, total: Option<u64>, items: usize },
    End,
}

/// Decide si ya toca emitir. Separado del canal para poder probarlo.
#[derive(Debug)]
pub struct Throttle {
    interval: Duration,
    last: Option<Instant>,
}

impl Throttle {
    pub fn new(interval: Duration) -> Self {
        Self { interval, last: None }
    }

    /// `true` la primera vez y luego como mucho una vez por intervalo.
    pub fn ready(&mut self, now: Instant) -> bool {
        match self.last {
            Some(last) if now.duration_since(last) < self.interval => false,
            _ => {
                self.last = Some(now);
                true
            }
        }
    }
}

pub struct ChannelProgress {
    channel: Channel<ProgressEvent>,
    throttle: Throttle,
    total: Option<u64>,
    done: u64,
    items: usize,
}

impl ChannelProgress {
    pub fn new(channel: Channel<ProgressEvent>) -> Self {
        Self {
            channel,
            throttle: Throttle::new(INTERVAL),
            total: None,
            done: 0,
            items: 0,
        }
    }

    fn send(&self, event: ProgressEvent) {
        // Si la ventana se cerró el envío falla; el análisis sigue igual.
        let _ = self.channel.send(event);
    }

    fn send_update(&self) {
        self.send(ProgressEvent::Update {
            done: self.done,
            total: self.total,
            items: self.items,
        });
    }
}

impl ProgressSink for ChannelProgress {
    fn phase(&mut self, name: &'static str) {
        self.send(ProgressEvent::Phase { name });
    }

    fn begin(&mut self, total: Option<u64>) {
        self.total = total;
        self.done = 0;
        self.items = 0;
        self.throttle = Throttle::new(INTERVAL);
        self.send(ProgressEvent::Begin { total });
    }

    fn update(&mut self, done: u64, items: usize) {
        self.done = done;
        self.items = items;
        if self.throttle.ready(Instant::now()) {
            self.send_update();
        }
    }

    fn end(&mut self) {
        self.send_update();
        self.send(ProgressEvent::End);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn throttle_deja_pasar_uno_por_intervalo() {
        let mut t = Throttle::new(Duration::from_millis(100));
        let t0 = Instant::now();
        assert!(t.ready(t0), "el primero siempre pasa");
        assert!(!t.ready(t0 + Duration::from_millis(50)));
        assert!(!t.ready(t0 + Duration::from_millis(99)));
        assert!(t.ready(t0 + Duration::from_millis(100)));
        assert!(!t.ready(t0 + Duration::from_millis(150)));
        assert!(t.ready(t0 + Duration::from_millis(250)));
    }

    #[test]
    fn eventos_con_el_formato_del_frontend() {
        let json = |e: &ProgressEvent| serde_json::to_string(e).unwrap();
        assert_eq!(
            json(&ProgressEvent::Update {
                done: 5,
                total: Some(10),
                items: 2
            }),
            r#"{"event":"update","data":{"done":5,"total":10,"items":2}}"#
        );
        assert_eq!(
            json(&ProgressEvent::Begin { total: None }),
            r#"{"event":"begin","data":{"total":null}}"#
        );
        assert_eq!(
            json(&ProgressEvent::Phase { name: "full" }),
            r#"{"event":"phase","data":{"name":"full"}}"#
        );
        assert_eq!(json(&ProgressEvent::End), r#"{"event":"end"}"#);
    }
}

//! The API connection the chat screen replies with, its health and the
//! labels the title bar shows.
//!
//! These fields used to be loose on `App` (`conn`, `health`, `server`,
//! `model`, `source`, `label`, `conn_rev`), so a handler could replace the
//! connection without resetting its health, bumping the revision stamp or
//! refreshing the title bar. They live in one type now: [`Backend::replace`]
//! moves the connection and its revision together, [`Backend::apply_labels`]
//! is the only writer of the derived labels, and health is only ticked here.

use super::conn;
use super::connection;
use super::Health;
use super::Services;

/// `host:port` of a URL, without the scheme or any path.
pub fn host_of(url: &str) -> String {
    let u = url.trim();
    let u = u.split_once("://").map(|(_, rest)| rest).unwrap_or(u);
    u.split('/').next().unwrap_or("").to_string()
}

pub struct Backend {
    conn: Option<conn::Connection>,
    health: Health,
    /// `host:port` of the connection, for the title bar.
    server: String,
    /// Model name recorded on finished replies.
    model: String,
    /// Backend kind (e.g. `llamacpp`).
    source: String,
    /// Title-bar label (`llamacpp`, or `no API connection`).
    label: String,
    /// Revision stamp bumped whenever the connection changes.
    rev: u64,
}

impl Backend {
    pub fn new(services: &Services) -> Backend {
        Backend {
            conn: None,
            health: Health::new_with_http(services.http.clone()),
            server: String::new(),
            model: String::new(),
            source: String::new(),
            label: String::new(),
            rev: 0,
        }
    }

    /// Revision stamp for job snapshots.
    pub fn rev(&self) -> u64 {
        self.rev
    }

    pub fn has_connection(&self) -> bool {
        self.conn.is_some()
    }

    pub fn connection(&self) -> Option<&conn::Connection> {
        self.conn.as_ref()
    }

    pub fn connection_mut(&mut self) -> Option<&mut conn::Connection> {
        self.conn.as_mut()
    }

    pub fn connection_cloned(&self) -> Option<conn::Connection> {
        self.conn.clone()
    }

    /// No connection is set, or the backend did not answer the last check.
    pub fn is_down(&self) -> bool {
        self.conn.is_none() || self.health.down()
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    #[cfg(test)]
    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    /// The title-bar connection label (`type@host:port`, or `no API connection`).
    #[cfg(test)]
    pub fn model_label(&self) -> String {
        if self.server.is_empty() {
            self.label.clone()
        } else {
            format!("{}@{}", self.label, self.server)
        }
    }

    /// Tick the periodic health check; returns a failure to show, if any.
    pub fn tick(&mut self, generating: bool) -> Option<String> {
        self.health.tick(self.conn.as_ref(), generating)
    }

    /// Replace the connection and bump its revision stamp together, resetting
    /// the health check so a stale result from the old connection cannot stick.
    pub fn replace(&mut self, c: Option<conn::Connection>) {
        self.rev += 1;
        self.health.reset();
        self.server = match &c {
            Some(c) => host_of(&c.url),
            None => String::new(),
        };
        self.conn = c;
    }

    /// Set the labels to a seed's backend view (start-up, before any
    /// connection has been loaded into this screen).
    pub fn set_labels(&mut self, source: String, model: String, label: String) {
        self.source = source;
        self.model = model;
        self.label = label;
    }

    /// Recompute the labels from the connection and its typed API settings
    /// (the only writer of `source`, `model` and `label`).
    pub fn apply_labels(&mut self, api: &crate::settings::ApiSettings) {
        let (source, model, label) = if self.conn.is_some() {
            connection::backend_info(api)
        } else {
            (
                String::new(),
                String::new(),
                "no API connection".to_string(),
            )
        };
        self.set_labels(source, model, label);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacing_the_connection_bumps_revision_and_resets_health() {
        let services = Services::new().unwrap();
        let mut b = Backend::new(&services);
        assert!(!b.has_connection());
        assert_eq!(b.rev(), 0);
        b.apply_labels(&crate::settings::ApiSettings::default());
        assert_eq!(b.model_label(), "no API connection");
        let c = conn::Connection::new("llamacpp_server", "local").unwrap();
        b.replace(Some(c));
        assert!(b.has_connection());
        assert_eq!(b.rev(), 1);
        b.replace(None);
        assert!(!b.has_connection());
        assert_eq!(b.rev(), 2);
    }

    #[test]
    fn removing_the_connection_clears_the_server_label() {
        let services = Services::new().unwrap();
        let mut b = Backend::new(&services);
        let c = conn::Connection::new("llamacpp_server", "local").unwrap();
        b.replace(Some(c));
        assert!(b.model_label().contains('@'));
        b.replace(None);
        b.apply_labels(&crate::settings::ApiSettings::default());
        assert_eq!(b.model_label(), "no API connection");
    }

    #[test]
    fn host_of_strips_scheme_and_path() {
        assert_eq!(host_of("http://127.0.0.1:8080/v1"), "127.0.0.1:8080");
        assert_eq!(host_of("localhost:11434"), "localhost:11434");
    }

    #[test]
    fn labels_follow_the_connection() {
        let services = Services::new().unwrap();
        let mut b = Backend::new(&services);
        let c = conn::Connection::new("llamacpp_server", "local").unwrap();
        b.replace(Some(c));
        let api = crate::settings::ApiSettings::from_connection(b.connection());
        b.apply_labels(&api);
        assert_eq!(b.model(), "");
        assert!(b.model_label().starts_with("chat@"));
        assert!(!b.is_down(), "fresh health is not down after reset");

        // merged: title_label_shows_the_model_name_for_any_api_type

        let services = Services::new().unwrap();
        let mut b = Backend::new(&services);
        let mut c = conn::Connection::new("chat", "online").unwrap();
        c.set("model", serde_json::json!("gpt-4o-mini"));
        b.replace(Some(c));
        let api = crate::settings::ApiSettings::from_connection(b.connection());
        b.apply_labels(&api);
        assert_eq!(b.model(), "gpt-4o-mini");
        assert_eq!(b.label(), "gpt-4o-mini");

        let mut c = conn::Connection::new("openrouter_chat", "online").unwrap();
        c.set(
            "model",
            serde_json::json!("meta-llama/llama-3.3-70b-instruct"),
        );
        b.replace(Some(c));
        let api = crate::settings::ApiSettings::from_connection(b.connection());
        b.apply_labels(&api);
        assert_eq!(b.label(), "meta-llama/llama-3.3-70b-instruct");
    }
}

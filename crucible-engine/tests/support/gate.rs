//! Helpers for the tests that use the gate.

use std::time::Duration;

use crucible_engine::{
    db::create_pool,
    gate::{Authorization, Depth, Gate, GateConfig, GateRequest, PrincipalType},
};
use sqlx::PgPool;
use uuid::Uuid;

use super::{
    add_episode, declare_namespace, declare_pack, declare_role, owner, url, visible_episodes,
};

pub const FLOORS: [f64; 3] = [0.85, 0.65, 0.40];

pub fn config() -> GateConfig {
    GateConfig::parse(include_str!("../../../config/gate.toml")).expect("valid configuration")
}

/// A pool as the engine uses.
pub fn app_pool() -> PgPool {
    create_pool(&url("CRUCIBLE_APP_DATABASE_URL"), 0).expect("valid URL")
}

/// A gate that waits long enough not to time out on a busy test computer.
pub fn patient_gate() -> Gate {
    Gate::new(config(), app_pool()).with_decision_timeout(Duration::from_secs(5))
}

/// A namespace with one role class and one episode.
pub struct Setup {
    pub namespace: String,
    pub role: String,
    pub episode: Uuid,
}

impl Setup {
    pub async fn new(sensitivity: &str, floors: [f64; 3]) -> Self {
        let mut owner = owner().await;
        let pack = declare_pack(&mut owner).await;
        let namespace = declare_namespace(&mut owner, &pack, sensitivity, floors).await;
        Self {
            role: declare_role(&mut owner, &pack, "unverified").await,
            episode: add_episode(&mut owner, &namespace).await,
            namespace,
        }
    }

    pub fn request(&self, principal_id: &str) -> GateRequest {
        GateRequest {
            principal_type: PrincipalType::Agent,
            principal_id: principal_id.to_owned(),
            role_class: self.role.clone(),
            declared_task: Some("test".to_owned()),
            namespace: self.namespace.clone(),
            requested_depth: Depth::Episodic,
        }
    }
}

/// Checks that access was granted exactly when a depth was, and returns the
/// episodes it can see.
pub async fn episodes(authorization: Authorization) -> Vec<Uuid> {
    let depth = authorization.decision.authorized_depth();
    assert_eq!(authorization.access.as_ref().map(|a| a.depth()), depth);
    match authorization.access {
        Some(mut access) => {
            let episodes = visible_episodes(access.connection()).await;
            access.finish().await.expect("finish");
            episodes
        }
        None => Vec::new(),
    }
}

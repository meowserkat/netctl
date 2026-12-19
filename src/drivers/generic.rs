//! SNMP-only devices (and standalone TP-Link EAPs): all monitoring comes from SNMP, all
//! control from the SSH shell / SNMP SET fallbacks in [`super::Node`].

use super::{Driver, unsupported};
use crate::model::{Action, ActionResult, Snapshot};
use anyhow::Result;
use async_trait::async_trait;

pub struct Generic;

#[async_trait]
impl Driver for Generic {
    fn features(&self) -> Vec<&'static str> {
        vec![]
    }
    async fn collect(&self) -> Result<Snapshot> {
        Ok(Snapshot::default())
    }
    async fn execute(&self, _action: &Action) -> Result<ActionResult> {
        unsupported()
    }
}

/// Stand-in for a device whose driver could not be built (e.g. a missing secret), so one
/// bad entry shows up as an error on the dashboard instead of stopping the server.
pub struct Failed(pub String);

#[async_trait]
impl Driver for Failed {
    fn features(&self) -> Vec<&'static str> {
        vec![]
    }
    async fn collect(&self) -> Result<Snapshot> {
        anyhow::bail!("device setup failed: {}", self.0)
    }
    async fn execute(&self, _action: &Action) -> Result<ActionResult> {
        anyhow::bail!("device setup failed: {}", self.0)
    }
}

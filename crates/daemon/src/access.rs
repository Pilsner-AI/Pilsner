//! Installation-wide access checks. The Community binary has no paid dependencies.
use anyhow::Result;
use serde_json::Value;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Origin {
    Local,
    Password,
    Device,
    Organization,
}

/// Host-side policy adapters must resolve identity and trusted resource bindings
/// independently; caller-supplied fields are requests, never proof of authority.
pub trait AccessPolicy: Send + Sync {
    fn authorize(
        &self,
        origin: Origin,
        session: Option<&str>,
        method: &str,
        input: &Value,
    ) -> Result<()>;
}

pub struct Community;
impl AccessPolicy for Community {
    fn authorize(&self, origin: Origin, _: Option<&str>, _: &str, _: &Value) -> Result<()> {
        anyhow::ensure!(
            origin != Origin::Organization,
            "organization sign-in unavailable"
        );
        Ok(())
    }
}

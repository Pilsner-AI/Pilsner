//! Owner-managed device pairing and encrypted Pilsner host links.
mod endpoint;
mod metadata;
mod protocol;
pub mod route_frame;
mod service;
mod state;

pub use endpoint::RelayEndpoint;
pub use metadata::MetadataPatch;
pub use protocol::{Operation, Scope};
pub use service::{DeviceRevoked, LinkClient, OperationRefused, RelayHost, RequestContext};
pub use state::{
    Destination, Device, HostDetails, Owner, PairingReview, Reachability, RegisteredHost,
    RegistrationSummary, Registry,
};

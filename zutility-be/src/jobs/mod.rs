pub mod address_pool;
pub mod catalogue_refresher;
pub mod rate_refresher;
pub mod secrets_maintenance;
pub mod workers;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerKind {
    ConfirmationWatcher,
    UtilityDispatcher,
    Sweeper,
    RateRefresher,
    OrderTimeoutReaper,
    CatalogueRefresher,
}

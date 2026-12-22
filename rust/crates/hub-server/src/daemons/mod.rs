//! Background daemons for scheduling, alert evaluation, connector collection, and maintenance.

pub mod alert_evaluator;
pub(crate) mod alert_rules;
pub mod collector;
pub mod health_checks;
pub mod maintenance;
pub mod scheduler;
pub mod webhook_events;

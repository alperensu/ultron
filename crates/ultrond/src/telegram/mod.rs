//! Telegram kapısının taşıma, uygulama ve yaşam döngüsü sınırları.

pub mod approval_callbacks;
pub mod bridge;
pub mod client;
pub mod commands;
pub mod contracts;
pub mod control;
pub mod credentials;
pub mod memory_callbacks;
pub mod notifications;

#[cfg(test)]
mod integration_tests;

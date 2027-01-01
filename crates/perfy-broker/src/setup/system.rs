//! The operating-system effects of the custom actions that tests cannot perform non-elevated (group
//! membership, service configuration, account lookups), behind one trait. Production uses [`Windows`]; the
//! unit tests use a recording stand-in (SG2-35: "unit tests on the fake OS layer"). Files and registry keys
//! are real in both: tests use scratch folders and `HKEY_CURRENT_USER`.

use perfy_win::account::{self, Account};
use perfy_win::svcsetup::{self, ServiceSettings};
use std::time::Duration;

/// How long a service may take to stop or start when a membership change restarts it.
pub const RESTART_TIMEOUT: Duration = Duration::from_secs(60);

pub trait System {
    fn lookup_sid(&self, sid: &str) -> Result<Option<Account>, String>;
    /// Whether the account has a `ProfileList` entry (it has logged on at least once).
    fn has_profile(&self, sid: &str) -> Result<bool, String>;
    fn add_member(&self, group: &str, member: &str) -> Result<bool, String>;
    fn remove_member(&self, group: &str, member: &str) -> Result<bool, String>;
    fn members(&self, group: &str) -> Result<Vec<String>, String>;
    fn set_failure_actions(&self, service: &str) -> Result<(), String>;
    fn set_sid_type(&self, service: &str) -> Result<(), String>;
    fn set_preshutdown(&self, service: &str) -> Result<(), String>;
    fn set_required_privileges(&self, service: &str) -> Result<(), String>;
    fn read_back(&self, service: &str) -> Result<Option<ServiceSettings>, String>;
    fn restart_if_running(&self, service: &str) -> Result<bool, String>;
}

/// The real machine.
pub struct Windows;

impl System for Windows {
    fn lookup_sid(&self, sid: &str) -> Result<Option<Account>, String> {
        account::lookup_sid(sid).map_err(|e| e.to_string())
    }

    fn has_profile(&self, sid: &str) -> Result<bool, String> {
        let key = format!("{}\\{sid}", super::plan::PROFILE_LIST);
        perfy_win::regsetup::read_strings(
            perfy_win::regsetup::Hive::LocalMachine,
            &key,
            "ProfileImagePath",
        )
        .map(|v| v.is_some_and(|v| v.iter().any(|p| !p.is_empty())))
        .map_err(|e| e.to_string())
    }

    fn add_member(&self, group: &str, member: &str) -> Result<bool, String> {
        perfy_win::groups::add_member(group, member).map_err(|e| e.to_string())
    }

    fn remove_member(&self, group: &str, member: &str) -> Result<bool, String> {
        perfy_win::groups::remove_member(group, member).map_err(|e| e.to_string())
    }

    fn members(&self, group: &str) -> Result<Vec<String>, String> {
        perfy_win::groups::members(group).map_err(|e| e.to_string())
    }

    fn set_failure_actions(&self, service: &str) -> Result<(), String> {
        svcsetup::set_failure_actions(
            service,
            &super::plan::RESTART_DELAYS_MS,
            super::plan::RESET_PERIOD_S,
        )
        .map_err(|e| e.to_string())
    }

    fn set_sid_type(&self, service: &str) -> Result<(), String> {
        svcsetup::set_sid_type(service, super::plan::SID_TYPE).map_err(|e| e.to_string())
    }

    fn set_preshutdown(&self, service: &str) -> Result<(), String> {
        svcsetup::set_preshutdown(service, super::plan::PRESHUTDOWN_MS).map_err(|e| e.to_string())
    }

    fn set_required_privileges(&self, service: &str) -> Result<(), String> {
        svcsetup::set_required_privileges(service, &super::plan::REQUIRED_PRIVILEGES)
            .map_err(|e| e.to_string())
    }

    fn read_back(&self, service: &str) -> Result<Option<ServiceSettings>, String> {
        svcsetup::read_back(service).map_err(|e| e.to_string())
    }

    fn restart_if_running(&self, service: &str) -> Result<bool, String> {
        svcsetup::restart_if_running(service, RESTART_TIMEOUT).map_err(|e| e.to_string())
    }
}

//! Application control service, independent of the desktop UI.
#![deny(unsafe_code)]

use moiren_plugin_host as plugin_host;

#[forbid(unsafe_code)]
pub mod scanner;
pub mod service;

#[cfg(any(test, feature = "test-support"))]
use service::ServiceRuntime;
#[cfg(any(test, feature = "test-support"))]
#[forbid(unsafe_code)]
pub mod test_harness;

#[cfg(test)]
use moiren_i18n as i18n;
#[cfg(test)]
use moiren_i18n::_rust_i18n_try_translate;

#[cfg(test)]
#[forbid(unsafe_code)]
mod i18n_test_support {
    pub(crate) fn zh(key: &str) -> String {
        moiren_i18n::t!(key, locale = moiren_i18n::SIMPLIFIED_CHINESE).into_owned()
    }
}

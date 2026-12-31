// VODKA Continued, 2026-12-29. Share the title's loopback policy with Native.
mod loopback;
pub use loopback::*;

use crate::host::function;
use crate::{HleExport, HleModule};

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "net",
        dlls: &["ws2_32.dll", "winhttp.dll"],
        exports: loopback::exports().into_iter().map(|(name, address)| HleExport { name, address }).collect(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn registry_keeps_the_guarded_entry_points() {
        let module = super::module();
        let lookup = |name| module.exports.iter().find(|entry| entry.name == name).unwrap().address;
        assert_eq!(lookup("connect"), lookup("#4"));
        assert_eq!(lookup("bind"), lookup("#2"));
        assert_eq!(lookup("sendto"), lookup("#20"));
        assert_eq!(lookup("WinHttpSendRequest"), super::WinHttpSendRequest as *const () as usize);
    }
}

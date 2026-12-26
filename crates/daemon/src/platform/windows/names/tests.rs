use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, KEY_WOW64_64KEY, RegDeleteKeyExW, RegDeleteTreeW, RegQueryValueExW,
};

use super::*;

struct Table(String);

impl Table {
    fn new(name: &str) -> Table {
        let id = std::process::id();
        let table = Table(format!(r"Software\DeepWorkTest-names-{name}-{id}"));
        assert!(table.key("").is_none());
        table
    }

    fn hide<const N: usize>(&self, names: [&str; N]) {
        hide(HKEY_CURRENT_USER, &self.0, &names.map(String::from)).unwrap();
    }

    fn key(&self, name: &str) -> Option<Key> {
        let path = format!(r"{}\{name}", self.0);
        Key::open(HKEY_CURRENT_USER, path.trim_end_matches('\\'), false)
    }

    /// The names in rule `rule`, if there is such a rule.
    fn names(&self, rule: usize) -> Option<Vec<String>> {
        let key = self.key(&rule_key(rule))?;
        let mut data = vec![0u16; 1 << 16];
        let mut len = (data.len() * 2) as u32;
        // SAFETY: `data` has room for `len` bytes.
        check(unsafe {
            RegQueryValueExW(
                key.handle(),
                wide("Name").as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                data.as_mut_ptr().cast(),
                &mut len,
            )
        })
        .unwrap();
        let text = String::from_utf16(&data[..len as usize / 2]).unwrap();
        let text = text.strip_suffix("\0\0").unwrap();
        Some(text.split('\0').map(String::from).collect())
    }
}

impl Drop for Table {
    fn drop(&mut self) {
        let path = wide(&self.0);
        // SAFETY: valid NUL-terminated path under HKEY_CURRENT_USER.
        unsafe {
            RegDeleteTreeW(HKEY_CURRENT_USER, path.as_ptr());
            RegDeleteKeyExW(HKEY_CURRENT_USER, path.as_ptr(), KEY_WOW64_64KEY, 0);
        }
    }
}

#[test]
fn exactly_the_given_names_are_hidden() {
    let table = Table::new("exact");
    table.hide([]);
    assert!(table.key("").is_none(), "nothing to hide, nothing written");
    table.hide(["example.com", "www.example.com"]);
    assert_eq!(table.names(0).unwrap(), ["example.com", "www.example.com"]);
    assert_eq!(table.names(1), None);
    let foreign = r"{00000000-1111-2222-3333-444444444444}";
    Key::create(table.key("").unwrap().handle(), foreign).unwrap();
    table.hide(["example.org"]);
    assert_eq!(table.names(0).unwrap(), ["example.org"]);
    table.hide([]);
    assert_eq!(table.names(0), None);
    assert!(table.key(foreign).is_some(), "somebody else's rule stays");
}

#[test]
fn many_names_take_several_rules_up_to_a_limit() {
    let table = Table::new("many");
    let hide = |count: usize| {
        let names: Vec<String> = (0..count).map(|i| format!("host{i}.example")).collect();
        super::hide(HKEY_CURRENT_USER, &table.0, &names).unwrap();
    };
    hide(NAMES + 1);
    assert_eq!(table.names(0).unwrap().len(), NAMES);
    assert_eq!(table.names(1).unwrap(), [format!("host{NAMES}.example")]);
    hide(NAMES * RULES + 7);
    assert_eq!(table.names(RULES - 1).unwrap().len(), NAMES);
    assert_eq!(table.names(RULES), None);
    hide(1);
    assert_eq!(table.names(0).unwrap(), ["host0.example"]);
    assert!((1..RULES).all(|rule| table.names(rule).is_none()));
}

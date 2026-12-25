//! [`make!`]: values with many fields on one line.

/// A value for a field: itself, or what a string or an array stands for.
pub trait Field<T> {
    fn field(self) -> T;
}

impl<T> Field<T> for T {
    fn field(self) -> T {
        self
    }
}

impl<T> Field<std::sync::Arc<T>> for T {
    fn field(self) -> std::sync::Arc<T> {
        self.into()
    }
}

impl Field<String> for &str {
    fn field(self) -> String {
        self.into()
    }
}

impl<const N: usize> Field<Vec<String>> for [&str; N] {
    fn field(self) -> Vec<String> {
        self.map(Into::into).into()
    }
}

impl<T, const N: usize> Field<Vec<T>> for [T; N] {
    fn field(self) -> Vec<T> {
        self.into()
    }
}

/// `make!(BlockConfig, name: "Work", websites: ["example.com"])`: the other
/// fields have their defaults, or come from `base` in
/// `make!(BlockConfig, ..base, name: "Work")`.
#[macro_export]
macro_rules! make {
    ($type:path, ..$base:expr $(, $field:ident: $value:expr)+ $(,)?) => {{
        let mut made: $type = $base;
        $(made.$field = $crate::make::Field::field($value);)+
        made
    }};
    ($type:path $(, $field:ident: $value:expr)+ $(,)?) => {
        $crate::make!($type, ..Default::default() $(, $field: $value)+)
    };
}

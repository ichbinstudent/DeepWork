/// A closure with its own clones of what it uses, as GTK's callbacks need:
/// `with!([ctx, label = self.label], move |_| label.set_text(&ctx.text()))`.
macro_rules! with {
    ([$($name:ident $(= $from:expr)?),* $(,)?], $closure:expr $(,)?) => {{
        $(let $name = with!(@clone $name $($from)?);)*
        $closure
    }};
    (@clone $name:ident) => { $name.clone() };
    (@clone $name:ident $from:expr) => { $from.clone() };
}

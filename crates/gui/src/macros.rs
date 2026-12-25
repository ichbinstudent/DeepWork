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

/// `append!(parent; a, b)`: puts the widgets into `parent`, one after the other.
macro_rules! append {
    ($parent:expr; $($child:expr),+ $(,)?) => {
        $($parent.append($child.upcast_ref::<gtk::Widget>());)+
    };
}

/// `widgets![a, b]`: an array of references to widgets of any type.
macro_rules! widgets {
    ($($widget:expr),+ $(,)?) => { [$($widget.upcast_ref::<gtk::Widget>()),+] };
}

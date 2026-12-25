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

/// A closure that does nothing any more once `ctrl` (an `Rc`) is gone:
/// `weak!([ctrl], |button| ctrl.submit(button))`.
macro_rules! weak {
    ([$($rc:tt)*], || $body:expr $(,)?) => { weak!(@closure [$($rc)*] [] $body) };
    ([$($rc:tt)*], |$($arg:tt $(: $type:ty)?),*| $body:expr $(,)?) => {
        weak!(@closure [$($rc)*] [$($arg $(: $type)?),*] $body)
    };
    (@closure [$name:ident] $args:tt $body:expr) => { weak!(@closure [$name = $name] $args $body) };
    (@closure [$name:ident = $from:expr] [$($args:tt)*] $body:expr) => {{
        let weak = std::rc::Rc::downgrade(&$from);
        move |$($args)*| {
            if let Some($name) = weak.upgrade() {
                $body;
            }
        }
    }};
}

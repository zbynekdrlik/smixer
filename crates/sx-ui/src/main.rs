use leptos::prelude::*;

fn main() {
    console_error_panic_hook::set_once();
    wstack_look::page::look();
    mount_to_body(sx_ui::App);
}

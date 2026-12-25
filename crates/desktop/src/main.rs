mod bar;
mod desk;
mod dialog;
mod editor;
mod files;
mod input;
mod login;
mod look;
mod menu;
mod monitor;
mod overview;
mod program;
mod rpc;
mod services;
mod settings;
mod software;
mod term;
mod trash;
mod usage;
mod viewer;
mod web;

fn main() {
    console_error_panic_hook::set_once();
    leptos::mount::mount_to_body(desk::Desktop);
}

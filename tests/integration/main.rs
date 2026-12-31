//! Chrome integration scenarios, built as one test binary so CI links once.
//! Run with `cargo test --test integration -- --ignored --test-threads=1`;
//! select a file with its module path, e.g. `-- --ignored page_coverage::`.

#![expect(
    clippy::float_cmp,
    clippy::too_many_lines,
    clippy::default_trait_access,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::case_sensitive_file_extension_comparisons,
    clippy::format_push_string,
    clippy::unreadable_literal,
    reason = "browser scenarios assert exact values and fail loudly"
)]

mod support;

mod actions;
mod append_text;
mod binary_post;
mod canvas_consistency;
mod cdp_lifecycle;
mod cdp_proxy;
#[cfg(target_os = "linux")]
mod certificates;
mod click_effects;
mod compression;
mod contexts;
mod convenience_actions;
mod cookie_state;
mod cut_off;
mod dialogs;
mod disk_leaks;
mod document;
mod drag;
mod drag_cancellation;
mod drag_coordination;
mod early_input;
mod edge_cases;
mod editors;
mod failure_injection;
mod fetch;
mod flows;
mod forms;
mod frame_response_capture;
mod frame_scroll;
mod frame_sessions;
mod grid_cells;
mod held_input;
mod held_moves;
mod hit_target;
mod html_drag;
mod input;
mod keyboard_text;
mod leaving_forms;
mod leaving_items;
mod lifecycle;
mod locators;
mod long_lists;
mod native_debug_port;
mod nested_frames;
mod network_idle;
mod number_fields;
mod owned_shutdown;
mod page_coverage;
#[cfg(feature = "patcher")]
mod patcher;
mod proxy_auth;
mod proxy_contexts;
#[cfg(feature = "recording")]
mod recording;
mod reliability;
mod repeated_looks;
mod request_capture;
mod role_names;
mod round_trips;
mod runtime_launch;
mod scroll_past;
mod shadow_click;
mod shared_chrome;
mod shortcuts;
mod sliders;
mod socket_messages;
mod stealth;
mod temporary_headers;
mod text_matching;
mod viewport;

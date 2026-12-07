pub mod audio;
pub mod ble;
pub mod dlc;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_blec::init())
        .invoke_handler(tauri::generate_handler![
            audio::preview_audio_conversion,
            dlc::inspect_dlc,
            dlc::build_custom_dlc,
            dlc::list_repo_dlcs,
            ble::scan_furbies,
            ble::connect_furby,
            ble::disconnect_furby,
            ble::set_antenna_color,
            ble::start_antenna_sequence,
            ble::stop_antenna_sequence,
            ble::trigger_action,
            ble::set_eyes_enabled,
            ble::set_mood_vectors,
            ble::get_furby_system_info,
            ble::cycle_lcd_debug,
            ble::set_sensor_stream,
            ble::set_furby_name,
            ble::list_dlc_slots,
            ble::activate_dlc_slot,
            ble::deactivate_dlc_slot,
            ble::delete_dlc_slot,
            ble::upload_and_activate_dlc,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

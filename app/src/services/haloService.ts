import { invoke } from "./transport";

export function hideHaloWindow(): Promise<void> {
  return invoke("hide_halo_window");
}

export function setWindowClickThrough(window: "halo", enabled: boolean): Promise<void> {
  return invoke("set_window_click_through", { window, enabled });
}
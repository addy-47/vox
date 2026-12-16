import { invoke } from "./transport";

/** Canonical pill status returned by the backend (mirrors `DictationPillStatusDto`). */
export interface DictationPillStatusDto {
  surface: string;
  gnomeStatus: string;
  gnomeError?: string;
}

export function getDictationPillStatus(): Promise<DictationPillStatusDto> {
  return invoke("get_dictation_pill_status");
}

export function installGnomePill(): Promise<DictationPillStatusDto> {
  return invoke("install_gnome_pill");
}

/** Expands/collapses the pill panel (window resize + GNOME bridge frame). */
export function setPillExpanded(expanded: boolean): Promise<void> {
  return invoke("set_pill_expanded", { expanded });
}

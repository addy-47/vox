// Vox Dictation Pill — GNOME Shell extension (Shell 46-49).
//
// Renders one top-center frosted-glass capsule 6px below the GNOME top bar:
// - Collapsed: Cairo-drawn glowing accent sphere + 7 smooth 60fps rounded bars
//   driven by real 3-band audio telemetry (low, mid, high, energy).
// - Expanded (click capsule): wrapped, auto-scrolling character-by-character
//   streaming text with newline-separated multi-utterance session persistence,
//   plus Stop/Start Mic, Copy, and History chevrons.
// - Two-way UDS over $XDG_RUNTIME_DIR/vox/halo.sock (VOX_HALO_SOCK override).

import Cairo from 'gi://cairo';
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Pango from 'gi://Pango';
import Shell from 'gi://Shell';
import St from 'gi://St';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import { Extension } from 'resource:///org/gnome/shell/extensions/extension.js';

const BAR_COUNT = 7;
const WATCHDOG_MS = 35_000;
const TERMINAL_FLASH_MS = 1_200;
const CHAR_STEP_MS = 22;
const WAVE_FRAME_MS = 16;
const ACCENT_TAIL_CHARS = 8;
const MAX_STREAM_HEIGHT = 176;
const STREAM_TEXT_WIDTH = 328;
const RECONNECT_MS = 2_000;
const MAX_HISTORY = 15;

function socketPath() {
    const override = GLib.getenv('VOX_HALO_SOCK');
    if (override && override.length > 0)
        return override;
    const runtime = GLib.get_user_runtime_dir();
    if (runtime && runtime.length > 0)
        return GLib.build_filenamev([runtime, 'vox', 'halo.sock']);
    return GLib.build_filenamev([
        GLib.get_home_dir(), '.vox', 'run', 'halo.sock',
    ]);
}

function parseHexRgb(hex) {
    const m = /^#([0-9a-f]{6})$/i.exec((hex || '').trim());
    if (!m)
        return [0, 219 / 255, 233 / 255];
    const val = parseInt(m[1], 16);
    return [((val >> 16) & 0xff) / 255, ((val >> 8) & 0xff) / 255, (val & 0xff) / 255];
}

function hexToRgbaCss(hex, alpha) {
    const [r, g, b] = parseHexRgb(hex);
    return `rgba(${Math.round(r * 255)}, ${Math.round(g * 255)}, ${Math.round(b * 255)}, ${alpha})`;
}

function isLightHex(hex) {
    const [r, g, b] = parseHexRgb(hex);
    return (0.299 * r + 0.587 * g + 0.114 * b) > 0.61;
}

export default class VoxHaloExtension extends Extension {
    enable() {
        this._wantVisible = false;
        this._expanded = false;
        this._micActive = true;
        this._history = [];
        this._historyIndex = -1;
        this._committedLines = [];
        this._currentUtterance = '';
        this._targetText = '';
        this._shownChars = 0;
        this._background = '#121216';
        this._foreground = '#f4f4f5';
        this._accent = '#00dbe9';
        this._accentRgb = parseHexRgb(this._accent);
        this._barValues = new Array(BAR_COUNT).fill(0.22);
        this._barTargets = new Array(BAR_COUNT).fill(0.22);

        this._watchdogId = 0;
        this._terminalHideId = 0;
        this._charTimerId = 0;
        this._waveTimerId = 0;
        this._copyResetId = 0;
        this._reconnectId = 0;
        this._cancellable = new Gio.Cancellable();
        this._stream = null;
        this._input = null;
        this._output = null;

        this._container = new St.BoxLayout({
            vertical: true,
            reactive: false,
            can_focus: false,
            visible: false,
        });
        this._container.connect('notify::width', () => this._reposition());

        this._pill = new St.BoxLayout({
            style_class: 'vox-halo-pill',
            vertical: true,
            reactive: true,
            can_focus: false,
            clip_to_allocation: true,
        });
        try {
            this._blurEffect = new Shell.BlurEffect({
                brightness: 0.72,
                sigma: 24,
                mode: Shell.BlurMode.BACKGROUND,
            });
            this._pill.add_effect(this._blurEffect);
        } catch (e) {
            this._blurEffect = null;
        }
        this._pill.connect('button-press-event', (_actor, event) => {
            if (event.get_button() !== 1)
                return Clutter.EVENT_PROPAGATE;
            this._setExpanded(!this._expanded);
            return Clutter.EVENT_STOP;
        });

        // Collapsed row: single Cairo DrawingArea for crisp glowing sphere + 7 rounded bars
        this._collapsedRow = new St.Bin({
            style_class: 'vox-halo-collapsed-row',
            reactive: false,
            can_focus: false,
            x_align: Clutter.ActorAlign.CENTER,
            y_align: Clutter.ActorAlign.CENTER,
        });
        this._waveCanvas = new St.DrawingArea({
            width: 68,
            height: 22,
            reactive: false,
        });
        this._waveCanvas.connect('repaint', (area) => this._drawWaveform(area));
        this._collapsedRow.set_child(this._waveCanvas);
        this._pill.add_child(this._collapsedRow);

        // Expanded text area: wrapped + auto-scrolling character stream (no sphere)
        this._scrollView = new St.ScrollView({
            style_class: 'vox-halo-stream-scroll',
            hscrollbar_policy: St.PolicyType.NEVER,
            vscrollbar_policy: St.PolicyType.NEVER,
            overlay_scrollbars: true,
            reactive: true,
            visible: false,
        });
        this._streamBox = new St.BoxLayout({
            vertical: true,
            reactive: false,
            can_focus: false,
        });
        this._streamLabel = new St.Label({
            style_class: 'vox-halo-stream-label',
            reactive: false,
            can_focus: false,
            text: '',
        });
        this._streamLabel.clutter_text.set_line_wrap(true);
        this._streamLabel.clutter_text.set_line_wrap_mode(Pango.WrapMode.WORD_CHAR);
        this._streamLabel.clutter_text.set_single_line_mode(false);
        this._streamLabel.clutter_text.set_ellipsize(Pango.EllipsizeMode.NONE);
        this._streamBox.add_child(this._streamLabel);
        this._scrollView.set_child(this._streamBox);
        this._pill.add_child(this._scrollView);

        // Expanded controls row: Mic Start/Stop + Copy + History chevrons
        this._controlsRow = new St.BoxLayout({
            style_class: 'vox-halo-controls',
            vertical: false,
            reactive: true,
            can_focus: false,
            y_align: Clutter.ActorAlign.CENTER,
            visible: false,
        });
        this._controlsRow.connect('button-press-event', () => Clutter.EVENT_STOP);

        this._micBtn = new St.Button({
            style_class: 'vox-halo-btn',
            can_focus: false,
        });
        const micInner = new St.BoxLayout({
            vertical: false,
            y_align: Clutter.ActorAlign.CENTER,
            style: 'spacing: 5px;',
        });
        this._micIcon = new St.Icon({
            icon_name: 'microphone-symbolic',
            icon_size: 13,
        });
        this._micLabel = new St.Label({text: 'Stop Mic'});
        micInner.add_child(this._micIcon);
        micInner.add_child(this._micLabel);
        this._micBtn.set_child(micInner);
        this._micBtn.connect('clicked', () => this._toggleMic());
        this._controlsRow.add_child(this._micBtn);

        this._copyBtn = new St.Button({
            style_class: 'vox-halo-btn',
            can_focus: false,
        });
        const copyInner = new St.BoxLayout({
            vertical: false,
            y_align: Clutter.ActorAlign.CENTER,
            style: 'spacing: 5px;',
        });
        this._copyIcon = new St.Icon({
            icon_name: 'edit-copy-symbolic',
            icon_size: 13,
        });
        this._copyLabel = new St.Label({text: 'Copy'});
        copyInner.add_child(this._copyIcon);
        copyInner.add_child(this._copyLabel);
        this._copyBtn.set_child(copyInner);
        this._copyBtn.connect('clicked', () => this._copyActiveText());
        this._controlsRow.add_child(this._copyBtn);

        const spacer = new St.Widget({x_expand: true});
        this._controlsRow.add_child(spacer);

        this._prevButton = new St.Button({
            style_class: 'vox-halo-chev',
            label: '‹',
            can_focus: false,
        });
        this._prevButton.connect('clicked', () => this._cycleHistory(-1));
        this._controlsRow.add_child(this._prevButton);

        this._histIdxLabel = new St.Label({
            style_class: 'vox-halo-hist-idx',
            text: 'Live',
            y_align: Clutter.ActorAlign.CENTER,
        });
        this._controlsRow.add_child(this._histIdxLabel);

        this._nextButton = new St.Button({
            style_class: 'vox-halo-chev',
            label: '›',
            can_focus: false,
        });
        this._nextButton.connect('clicked', () => this._cycleHistory(1));
        this._controlsRow.add_child(this._nextButton);

        this._pill.add_child(this._controlsRow);
        this._container.add_child(this._pill);

        Main.layoutManager.addTopChrome(this._container, {
            affectsStruts: false,
            trackFullscreen: false,
        });
        Main.layoutManager.connectObject(
            'monitors-changed', () => this._reposition(), this);

        Main.overview.connectObject(
            'showing', () => this._container.hide(),
            'hiding', () => {
                if (this._wantVisible) {
                    this._reposition();
                    this._container.show();
                }
            }, this);
        Main.sessionMode.connectObject(
            'updated', () => {
                const locked = Main.sessionMode.lockDialog &&
                    Main.sessionMode.lockDialog.active;
                if (locked)
                    this._container.hide();
                else if (this._wantVisible) {
                    this._reposition();
                    this._container.show();
                }
            }, this);

        this._writeActiveMarker();
        this._connect();
    }

    disable() {
        this._clearTimers();
        if (this._reconnectId) {
            GLib.Source.remove(this._reconnectId);
            this._reconnectId = 0;
        }
        this._cancellable.cancel();
        if (this._input) {
            try { this._input.close(null); } catch (e) { /* already closed */ }
            this._input = null;
        }
        if (this._output) {
            try { this._output.close(null); } catch (e) { /* already closed */ }
            this._output = null;
        }
        if (this._stream) {
            try { this._stream.close(null); } catch (e) { /* already closed */ }
            this._stream = null;
        }
        Main.layoutManager.disconnectObject(this);
        Main.overview.disconnectObject(this);
        Main.sessionMode.disconnectObject(this);
        try {
            Main.layoutManager.removeChrome(this._container);
        } catch (e) { /* chrome already removed */ }
        this._container.destroy();
        this._container = null;
    }

    _clearTimers() {
        for (const key of ['_watchdogId', '_terminalHideId', '_charTimerId', '_waveTimerId', '_copyResetId']) {
            if (this[key]) {
                GLib.Source.remove(this[key]);
                this[key] = 0;
            }
        }
    }

    _reposition() {
        if (!this._container)
            return;
        const monitor = Main.layoutManager.primaryMonitor;
        if (!monitor)
            return;
        const panelHeight = Main.panel && Main.panel.visible ? Main.panel.height : 0;
        const [, natWidth] = this._container.get_preferred_width(-1);
        const x = Math.round(monitor.x + (monitor.width - natWidth) / 2);
        const y = Math.round(monitor.y + panelHeight + 6);
        this._container.set_position(x, y);
    }

    _writeActiveMarker() {
        try {
            const dir = GLib.build_filenamev([
                GLib.get_user_data_dir(), 'vox-halo',
            ]);
            GLib.mkdir_with_parents(dir, 0o755);
            GLib.file_set_contents(
                GLib.build_filenamev([dir, 'active']), '1');
        } catch (e) {
            // Best-effort status signalling only.
        }
    }

    _connect() {
        if (!this._container)
            return;
        const client = new Gio.SocketClient({
            family: Gio.SocketFamily.UNIX,
            type: Gio.SocketType.STREAM,
        });
        const address = new Gio.UnixSocketAddress({path: socketPath()});
        client.connect_async(address, this._cancellable, (c, res) => {
            let stream = null;
            try {
                stream = c.connect_finish(res);
            } catch (e) {
                this._scheduleReconnect();
                return;
            }
            if (!this._container)
                return;
            this._stream = stream;
            this._input = new Gio.DataInputStream({
                base_stream: stream.get_input_stream(),
                close_base_stream: false,
            });
            this._output = stream.get_output_stream();
            this._readLine();
        });
    }

    _sendCommand(payload) {
        if (!this._output)
            return;
        try {
            const bytes = new TextEncoder().encode(JSON.stringify(payload) + '\n');
            this._output.write_all(bytes, null);
        } catch (e) {
            // Reconnect handles dropped sockets.
        }
    }

    _scheduleReconnect() {
        if (!this._container || this._reconnectId)
            return;
        this._reconnectId = GLib.timeout_add(GLib.PRIORITY_DEFAULT,
            RECONNECT_MS, () => {
                this._reconnectId = 0;
                this._connect();
                return GLib.SOURCE_REMOVE;
            });
    }

    _readLine() {
        this._input.read_line_async(GLib.PRIORITY_DEFAULT,
            this._cancellable, (stream, res) => {
                if (!this._container)
                    return;
                let line = null;
                try {
                    [line] = stream.read_line_finish_utf8(res);
                } catch (e) {
                    this._input = null;
                    this._output = null;
                    this._stream = null;
                    this._scheduleReconnect();
                    return;
                }
                if (line === null) {
                    this._input = null;
                    this._output = null;
                    this._stream = null;
                    this._scheduleReconnect();
                    return;
                }
                this._handleFrame(line);
                this._readLine();
            });
    }

    _resetWatchdog() {
        if (this._watchdogId)
            GLib.Source.remove(this._watchdogId);
        this._watchdogId = GLib.timeout_add(GLib.PRIORITY_DEFAULT,
            WATCHDOG_MS, () => {
                this._watchdogId = 0;
                this._hideNow();
                return GLib.SOURCE_REMOVE;
            });
    }

    _hideNow() {
        this._wantVisible = false;
        if (this._terminalHideId) {
            GLib.Source.remove(this._terminalHideId);
            this._terminalHideId = 0;
        }
        if (this._charTimerId) {
            GLib.Source.remove(this._charTimerId);
            this._charTimerId = 0;
        }
        if (this._waveTimerId) {
            GLib.Source.remove(this._waveTimerId);
            this._waveTimerId = 0;
        }
        this._commitCurrentUtterance();
        this._rememberSession();
        this._committedLines = [];
        this._currentUtterance = '';
        this._targetText = '';
        this._shownChars = 0;
        this._expanded = false;
        this._syncExpandedVisibility();
        if (this._container)
            this._container.hide();
    }

    _scheduleTerminalHide() {
        if (this._terminalHideId)
            GLib.Source.remove(this._terminalHideId);
        this._terminalHideId = GLib.timeout_add(GLib.PRIORITY_DEFAULT,
            TERMINAL_FLASH_MS, () => {
                this._terminalHideId = 0;
                this._hideNow();
                return GLib.SOURCE_REMOVE;
            });
    }

    _applyTheme(theme) {
        if (!theme || typeof theme !== 'object')
            return;
        const background = typeof theme.background === 'string' &&
            theme.background.startsWith('#') ? theme.background : null;
        const accent = typeof theme.accent === 'string' &&
            theme.accent.startsWith('#') ? theme.accent : null;
        if (background) {
            this._background = background;
            this._foreground = isLightHex(background) ? '#18181b' : '#f4f4f5';
        }
        if (accent) {
            this._accent = accent;
            this._accentRgb = parseHexRgb(accent);
        }
        this._pill.set_style(
            `background-color: ${hexToRgbaCss(this._background, 0.74)}; ` +
            'border: 1px solid rgba(255, 255, 255, 0.14);');
        this._micIcon.set_style(
            `color: ${this._micActive ? this._accent : this._foreground};`);
        this._waveCanvas.queue_repaint();
        this._renderStreamMarkup();
    }

    _ensureWaveLoop() {
        if (this._waveTimerId || !this._wantVisible || this._expanded)
            return;
        this._waveTimerId = GLib.timeout_add(GLib.PRIORITY_DEFAULT,
            WAVE_FRAME_MS, () => {
                if (!this._wantVisible || this._expanded) {
                    this._waveTimerId = 0;
                    return GLib.SOURCE_REMOVE;
                }
                let moving = false;
                for (let i = 0; i < BAR_COUNT; i++) {
                    const target = this._micActive ? this._barTargets[i] : 0.18;
                    const prev = this._barValues[i];
                    const alpha = target > prev ? 0.38 : 0.18;
                    const next = prev + (target - prev) * alpha;
                    if (Math.abs(next - prev) > 0.004)
                        moving = true;
                    this._barValues[i] = next;
                }
                if (moving)
                    this._waveCanvas.queue_repaint();
                return GLib.SOURCE_CONTINUE;
            });
    }

    _drawWaveform(area) {
        const cr = area.get_context();
        const [width, height] = area.get_surface_size();
        const [r, g, b] = this._accentRgb;
        const cy = height / 2;

        // Soft glowing sphere on the left
        const dotX = 5;
        if (this._micActive) {
            const glow = new Cairo.RadialGradient(dotX, cy, 1, dotX, cy, 6);
            glow.addColorStopRGBA(0, r, g, b, 0.55);
            glow.addColorStopRGBA(1, r, g, b, 0.0);
            cr.setSource(glow);
            cr.arc(dotX, cy, 6, 0, Math.PI * 2);
            cr.fill();
        }
        cr.setSourceRGBA(r, g, b, this._micActive ? 1.0 : 0.35);
        cr.arc(dotX, cy, 3.2, 0, Math.PI * 2);
        cr.fill();

        // 7 rounded-cap audio-reactive bars
        const startX = 18;
        const stepX = 6.5;
        const maxHalfH = (height - 4) / 2;
        cr.setLineWidth(2.6);
        cr.setLineCap(Cairo.LineCap.ROUND);
        for (let i = 0; i < BAR_COUNT; i++) {
            const x = startX + i * stepX;
            const halfH = Math.max(1.5, this._barValues[i] * maxHalfH);
            const alpha = this._micActive ? (0.65 + this._barValues[i] * 0.35) : 0.30;
            cr.setSourceRGBA(r, g, b, alpha);
            cr.moveTo(x, cy - halfH);
            cr.lineTo(x, cy + halfH);
            cr.stroke();
        }
        cr.$dispose();
    }

    _syncExpandedVisibility() {
        if (this._expanded) {
            if (this._waveTimerId) {
                GLib.Source.remove(this._waveTimerId);
                this._waveTimerId = 0;
            }
            this._pill.add_style_class_name('vox-halo-pill-expanded');
            this._collapsedRow.hide();
            this._scrollView.show();
            this._controlsRow.show();
            this._refreshStreamText();
        } else {
            this._pill.remove_style_class_name('vox-halo-pill-expanded');
            this._scrollView.hide();
            this._controlsRow.hide();
            this._collapsedRow.show();
            this._ensureWaveLoop();
            this._waveCanvas.queue_repaint();
        }
        this._reposition();
    }

    _setExpanded(expanded) {
        this._expanded = expanded;
        this._syncExpandedVisibility();
    }

    _toggleMic() {
        this._micActive = !this._micActive;
        this._micLabel.set_text(this._micActive ? 'Stop Mic' : 'Start Mic');
        this._micIcon.set_icon_name(
            this._micActive ? 'microphone-symbolic' : 'microphone-disabled-symbolic');
        this._micIcon.set_style(
            `color: ${this._micActive ? this._accent : this._foreground};`);
        this._waveCanvas.queue_repaint();
        this._sendCommand({cmd: this._micActive ? 'mic_start' : 'mic_stop'});
    }

    _sessionText() {
        const parts = [...this._committedLines];
        const live = this._currentUtterance.trim();
        if (live)
            parts.push(live);
        return parts.join('\n');
    }

    _commitCurrentUtterance() {
        const text = this._currentUtterance.trim();
        if (text && this._committedLines[this._committedLines.length - 1] !== text)
            this._committedLines.push(text);
        this._currentUtterance = '';
    }

    _rememberSession() {
        const full = this._sessionText().trim();
        if (!full)
            return;
        if (this._history[this._history.length - 1] !== full) {
            this._history.push(full);
            if (this._history.length > MAX_HISTORY)
                this._history.shift();
        }
        this._historyIndex = -1;
    }

    _copyActiveText() {
        const text = this._historyIndex >= 0
            ? (this._history[this._historyIndex] || '')
            : (this._sessionText() || this._history[this._history.length - 1] || '');
        if (!text)
            return;
        St.Clipboard.get_default().set_text(St.ClipboardType.CLIPBOARD, text);
        this._sendCommand({cmd: 'copy', text});
        this._copyLabel.set_text('Copied');
        if (this._copyResetId)
            GLib.Source.remove(this._copyResetId);
        this._copyResetId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 1200, () => {
            this._copyResetId = 0;
            this._copyLabel.set_text('Copy');
            return GLib.SOURCE_REMOVE;
        });
    }

    _cycleHistory(delta) {
        if (this._history.length === 0)
            return;
        if (this._historyIndex < 0)
            this._historyIndex = this._history.length - 1;
        else
            this._historyIndex += delta;

        if (this._historyIndex >= this._history.length)
            this._historyIndex = -1;
        else if (this._historyIndex < 0)
            this._historyIndex = 0;

        this._refreshStreamText();
    }

    _setTargetText(text, immediate) {
        this._targetText = text || '';
        if (immediate) {
            this._shownChars = this._targetText.length;
            this._renderStreamMarkup();
            return;
        }
        if (this._shownChars > this._targetText.length)
            this._shownChars = this._targetText.length;
        this._ensureCharTimer();
    }

    _ensureCharTimer() {
        if (this._charTimerId || !this._expanded)
            return;
        this._charTimerId = GLib.timeout_add(GLib.PRIORITY_DEFAULT,
            CHAR_STEP_MS, () => {
                if (!this._expanded || this._shownChars >= this._targetText.length) {
                    this._charTimerId = 0;
                    this._renderStreamMarkup();
                    return GLib.SOURCE_REMOVE;
                }
                const remaining = this._targetText.length - this._shownChars;
                const step = remaining > 24 ? 3 : remaining > 10 ? 2 : 1;
                this._shownChars = Math.min(this._targetText.length, this._shownChars + step);
                this._renderStreamMarkup();
                return GLib.SOURCE_CONTINUE;
            });
    }

    _renderStreamMarkup() {
        if (!this._streamLabel)
            return;
        const shown = this._targetText.slice(0, this._shownChars);
        if (!shown) {
            const placeholder = this._micActive ? 'Listening...' : 'Mic paused';
            this._streamLabel.clutter_text.set_markup(
                `<span foreground="${this._foreground}88">${GLib.markup_escape_text(placeholder, -1)}</span>`);
            return;
        }
        const streaming = this._historyIndex < 0 && this._micActive;
        const splitIdx = streaming ? Math.max(0, shown.length - ACCENT_TAIL_CHARS) : shown.length;
        const settled = GLib.markup_escape_text(shown.slice(0, splitIdx), -1);
        const fresh = GLib.markup_escape_text(shown.slice(splitIdx), -1);
        let markup = `<span foreground="${this._foreground}">${settled}</span>`;
        if (fresh)
            markup += `<span foreground="${this._accent}">${fresh}</span>`;
        if (streaming)
            markup += `<span foreground="${this._accent}">|</span>`;
        this._streamLabel.clutter_text.set_markup(markup);

        const [, natHeight] = this._streamLabel.clutter_text.get_preferred_height(STREAM_TEXT_WIDTH);
        const contentHeight = Math.ceil(natHeight) + 22;
        if (contentHeight <= MAX_STREAM_HEIGHT) {
            this._scrollView.vscrollbar_policy = St.PolicyType.NEVER;
            this._scrollView.set_height(Math.max(42, contentHeight));
        } else {
            this._scrollView.vscrollbar_policy = St.PolicyType.AUTOMATIC;
            this._scrollView.set_height(MAX_STREAM_HEIGHT);
        }

        const vadj = this._scrollView.vadjustment ??
            this._scrollView.get_vscroll_bar()?.get_adjustment();
        if (vadj)
            vadj.set_value(Math.max(0, vadj.upper - vadj.page_size));
    }

    _refreshStreamText() {
        if (this._historyIndex >= 0 && this._history[this._historyIndex]) {
            this._histIdxLabel.set_text(
                `${this._historyIndex + 1}/${this._history.length}`);
            this._setTargetText(this._history[this._historyIndex], true);
        } else {
            this._histIdxLabel.set_text('Live');
            this._setTargetText(this._sessionText(), false);
        }
    }

    _handleFrame(line) {
        let frame;
        try {
            frame = JSON.parse(line);
        } catch (e) {
            return;
        }
        if (frame.theme)
            this._applyTheme(frame.theme);
        if (Array.isArray(frame.b) && frame.b.length === 4) {
            this._applyBands(frame.b[0], frame.b[1], frame.b[2], frame.b[3]);
            return;
        }
        if (typeof frame.expanded === 'boolean')
            this._setExpanded(frame.expanded);
        if (frame.visible === undefined)
            return;

        if (!frame.visible) {
            if (!this._terminalHideId)
                this._hideNow();
            return;
        }

        if (this._terminalHideId) {
            GLib.Source.remove(this._terminalHideId);
            this._terminalHideId = 0;
        }
        this._wantVisible = true;
        this._resetWatchdog();

        const tail = typeof frame.tailText === 'string' && frame.tailText.length > 0
            ? frame.tailText : null;
        const terminal = typeof frame.terminal === 'string' && frame.terminal.length > 0
            ? frame.terminal : null;

        if (frame.phase === 'listening' || frame.phase === 'speaking') {
            this._micActive = true;
            this._micLabel.set_text('Stop Mic');
            this._micIcon.set_icon_name('microphone-symbolic');
            this._micIcon.set_style(`color: ${this._accent};`);
        }

        if (tail) {
            this._currentUtterance = tail;
            if (this._expanded && this._historyIndex < 0)
                this._setTargetText(this._sessionText(), false);
        } else if (terminal) {
            this._commitCurrentUtterance();
            if (this._expanded && !this._sessionText())
                this._setTargetText(terminal, true);
            if (frame.phase === 'idle')
                this._scheduleTerminalHide();
        } else if (frame.phase === 'finalizing') {
            this._commitCurrentUtterance();
            if (this._expanded && this._historyIndex < 0)
                this._setTargetText(this._sessionText(), true);
        } else if (frame.phase === 'listening') {
            this._commitCurrentUtterance();
            if (this._expanded && this._historyIndex < 0 && !this._sessionText())
                this._setTargetText('', true);
        }

        const locked = Main.sessionMode.lockDialog &&
            Main.sessionMode.lockDialog.active;
        const overviewOpen = Main.overview.visible;
        if (!locked && !overviewOpen) {
            this._reposition();
            this._container.show();
            this._ensureWaveLoop();
        } else {
            this._container.hide();
        }
    }

    _applyBands(low, mid, high, energy) {
        if (!this._wantVisible || this._expanded || !this._micActive)
            return;
        this._barTargets = [
            Math.min(1.0, Math.max(0.20, low * 0.75 + energy * 0.15)),
            Math.min(1.0, Math.max(0.20, low * 0.95 + energy * 0.15)),
            Math.min(1.0, Math.max(0.20, mid * 0.85 + energy * 0.15)),
            Math.min(1.0, Math.max(0.20, mid * 1.00 + energy * 0.15)),
            Math.min(1.0, Math.max(0.20, mid * 0.90 + energy * 0.15)),
            Math.min(1.0, Math.max(0.20, high * 0.95 + energy * 0.15)),
            Math.min(1.0, Math.max(0.20, high * 0.75 + energy * 0.15)),
        ];
    }
}

// Vox Dictation Pill — GNOME Shell extension (Shell 46-49).
//
// Renders one top-center capsule: seven energy bars while waiting for
// speech, then a single-line tail of live text, colored by the host's
// configured theme background and accent. Clicking the capsule expands a
// panel with a mic icon, history chevrons and an Escape hint; clicks
// anywhere outside the capsule pass through to the apps beneath. Frames
// arrive as newline-delimited JSON over $XDG_RUNTIME_DIR/vox/halo.sock
// (VOX_HALO_SOCK override). A 35s watchdog hides the pill if the host
// stops sending frames.

import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Pango from 'gi://Pango';
import St from 'gi://St';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import { Extension } from 'resource:///org/gnome/shell/extensions/extension.js';

const BAR_COUNT = 7;
const WATCHDOG_MS = 35_000;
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

export default class VoxHaloExtension extends Extension {
    enable() {
        this._wantVisible = false;
        this._tailActive = false;
        this._expanded = false;
        this._history = [];
        this._historyIndex = -1;
        this._lastTail = '';
        this._background = '#141417';
        this._accent = '#00dbe9';
        this._watchdogId = 0;
        this._reconnectId = 0;
        this._cancellable = new Gio.Cancellable();
        this._stream = null;
        this._input = null;

        this._container = new St.BoxLayout({
            vertical: true,
            reactive: false,
            can_focus: false,
            visible: false,
        });

        this._capsule = new St.BoxLayout({
            style_class: 'vox-halo-pill',
            reactive: true,
            can_focus: false,
            vertical: false,
        });
        this._capsule.connect('button-press-event', () => {
            this._setExpanded(!this._expanded);
            return Clutter.EVENT_STOP;
        });

        this._dot = new St.Bin({style_class: 'vox-halo-dot', reactive: false});
        this._capsule.add_child(this._dot);

        this._barsBox = new St.BoxLayout({
            vertical: false,
            reactive: false,
            can_focus: false,
            y_align: Clutter.ActorAlign.CENTER,
        });
        this._bars = [];
        for (let i = 0; i < BAR_COUNT; i++) {
            const bar = new St.Bin({style_class: 'vox-halo-bar', reactive: false});
            bar.set_style('height: 4px;');
            this._bars.push(bar);
            this._barsBox.add_child(bar);
        }
        this._capsule.add_child(this._barsBox);

        this._label = new St.Label({
            style_class: 'vox-halo-label',
            reactive: false,
            can_focus: false,
            text: '',
        });
        this._label.clutter_text.set_ellipsize(Pango.EllipsizeMode.END);
        this._label.clutter_text.set_single_line_mode(true);
        this._capsule.add_child(this._label);
        this._label.hide();
        this._container.add_child(this._capsule);

        this._panel = new St.BoxLayout({
            style_class: 'vox-halo-panel',
            vertical: true,
            reactive: true,
            can_focus: false,
            visible: false,
        });
        const row = new St.BoxLayout({
            vertical: false,
            reactive: false,
            can_focus: false,
            y_align: Clutter.ActorAlign.CENTER,
        });
        this._micIcon = new St.Icon({
            icon_name: 'microphone-symbolic',
            icon_size: 16,
            reactive: false,
        });
        row.add_child(this._micIcon);

        this._historyLabel = new St.Label({
            style_class: 'vox-halo-history-label',
            reactive: false,
            can_focus: false,
            text: '',
        });
        this._historyLabel.clutter_text.set_ellipsize(Pango.EllipsizeMode.END);
        this._historyLabel.clutter_text.set_single_line_mode(true);
        row.add_child(this._historyLabel);

        this._prevButton = new St.Button({label: '‹', can_focus: false});
        this._prevButton.connect('clicked', () => this._cycleHistory(-1));
        row.add_child(this._prevButton);
        this._nextButton = new St.Button({label: '›', can_focus: false});
        this._nextButton.connect('clicked', () => this._cycleHistory(1));
        row.add_child(this._nextButton);
        this._panel.add_child(row);

        this._hint = new St.Label({
            style_class: 'vox-halo-hint',
            reactive: false,
            can_focus: false,
            text: 'Press Escape to close',
        });
        this._panel.add_child(this._hint);
        this._container.add_child(this._panel);

        Main.layoutManager.addTopChrome(this._container, {
            affectsStruts: false,
            trackFullscreen: false,
        });

        Main.overview.connectObject(
            'showing', () => this._container.hide(),
            'hiding', () => {
                if (this._wantVisible)
                    this._container.show();
            }, this);
        Main.sessionMode.connectObject(
            'updated', () => {
                const locked = Main.sessionMode.lockDialog &&
                    Main.sessionMode.lockDialog.active;
                if (locked)
                    this._container.hide();
                else if (this._wantVisible)
                    this._container.show();
            }, this);

        this._writeActiveMarker();
        this._connect();
    }

    disable() {
        if (this._watchdogId) {
            GLib.Source.remove(this._watchdogId);
            this._watchdogId = 0;
        }
        if (this._reconnectId) {
            GLib.Source.remove(this._reconnectId);
            this._reconnectId = 0;
        }
        this._cancellable.cancel();
        if (this._input) {
            try { this._input.close(null); } catch (e) { /* already closed */ }
            this._input = null;
        }
        if (this._stream) {
            try { this._stream.close(null); } catch (e) { /* already closed */ }
            this._stream = null;
        }
        Main.overview.disconnectObject(this);
        Main.sessionMode.disconnectObject(this);
        try {
            Main.layoutManager.removeChrome(this._container);
        } catch (e) { /* chrome already removed */ }
        this._container.destroy();
        this._container = null;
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
            // Marker is best-effort status signalling only.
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
            this._readLine();
        });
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
                    this._stream = null;
                    this._scheduleReconnect();
                    return;
                }
                if (line === null) {
                    this._input = null;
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
                this._wantVisible = false;
                this._container.hide();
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
        if (background)
            this._background = background;
        if (accent)
            this._accent = accent;
        const capsuleStyle = `background-color: ${this._background}E6; ` +
            'border: 1px solid rgba(255, 255, 255, 0.14);';
        this._capsule.set_style(capsuleStyle);
        this._panel.set_style(capsuleStyle);
        this._dot.set_style(`background-color: ${this._accent};`);
        for (const bar of this._bars)
            bar.set_style(`background-color: ${this._accent}; height: 4px;`);
        this._label.set_style(`color: ${this._accent};`);
        this._historyLabel.set_style(`color: ${this._accent};`);
        this._micIcon.set_style(`color: ${this._accent};`);
    }

    _setExpanded(expanded) {
        this._expanded = expanded;
        if (expanded) {
            this._refreshHistoryLabel();
            this._panel.show();
        } else {
            this._panel.hide();
        }
    }

    _cycleHistory(delta) {
        if (this._history.length === 0)
            return;
        if (this._historyIndex < 0)
            this._historyIndex = this._history.length - 1;
        this._historyIndex = Math.max(0, Math.min(
            this._history.length - 1, this._historyIndex + delta));
        this._refreshHistoryLabel();
    }

    _refreshHistoryLabel() {
        let text = this._lastTail;
        if (this._historyIndex >= 0 && this._history[this._historyIndex])
            text = this._history[this._historyIndex];
        this._historyLabel.set_text(text);
    }

    _rememberUtterance() {
        const text = this._lastTail.trim();
        if (!text)
            return;
        if (this._history[this._history.length - 1] !== text) {
            this._history.push(text);
            if (this._history.length > MAX_HISTORY)
                this._history.shift();
        }
        this._historyIndex = -1;
        this._refreshHistoryLabel();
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
        if (typeof frame.expanded === 'boolean')
            this._setExpanded(frame.expanded);
        if (frame.visible === undefined)
            return;
        if (!frame.visible) {
            this._wantVisible = false;
            this._tailActive = false;
            this._container.hide();
            return;
        }
        this._wantVisible = true;
        this._resetWatchdog();

        const tail = typeof frame.tailText === 'string' && frame.tailText.length > 0
            ? frame.tailText : null;
        const terminal = typeof frame.terminal === 'string' && frame.terminal.length > 0
            ? frame.terminal : null;

        if (tail) {
            this._tailActive = true;
            this._lastTail = tail;
            this._label.set_text(tail);
            this._barsBox.hide();
            this._label.show();
        } else if (terminal) {
            this._rememberUtterance();
            this._label.set_text(terminal);
            this._barsBox.hide();
            this._label.show();
        } else if (frame.phase === 'finalizing') {
            this._rememberUtterance();
            if (this._lastTail) {
                this._label.set_text(this._lastTail);
                this._barsBox.hide();
                this._label.show();
            }
        } else {
            this._tailActive = false;
            this._barsBox.show();
            this._label.hide();
            if (typeof frame.level === 'number')
                this._applyLevel(frame.level);
        }
        if (frame.phase === 'speaking' && tail)
            this._refreshHistoryLabel();

        const locked = Main.sessionMode.lockDialog &&
            Main.sessionMode.lockDialog.active;
        const overviewOpen = Main.overview.visible;
        if (!locked && !overviewOpen)
            this._container.show();
        else
            this._container.hide();
    }

    _applyLevel(level) {
        const clamped = Math.max(0, Math.min(1, level));
        for (let i = 0; i < BAR_COUNT; i++) {
            const frac = Math.max(0, Math.min(1, clamped * 1.4 - i * 0.12));
            const height = Math.round(3 + frac * 11);
            this._bars[i].set_style(
                `background-color: ${this._accent}; height: ${height}px;`);
        }
    }
}

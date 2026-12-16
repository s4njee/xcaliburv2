// The session window from backlog-xv.md G4.1, in xxplorer's Dark theme: blackbird::theme's
// mkit_dark palette (near-black, neutral grey selections, blue accent) in Inter and OpenMono.
// Sizes follow xxplorer plan.md §3.2.
import QtQuick
import QtQuick.Layouts
import XvSpike

Window {
    id: win
    required property string clip
    width: 1600
    height: 960
    visible: false
    title: "freya — xv"
    color: c.bg_canvas
    flags: Qt.Window | Qt.FramelessWindowHint

    readonly property var c: ({
        bg_canvas: "#080808", bg_app: "#161616", bg_panel: "#161616", bg_chrome: "#080808",
        bg_row_alt: "#1b1b1b", bg_elevated: "#242424", bg_control: "#242424",
        bg_control_active: "#2e2e2e", bg_control_selected: "#3a3a3a", bg_track: "#1b1b1b",
        bg_toolbar: "#080808", border_strong: "#454545", border_default: "#2d2d2d",
        border_control: "#2d2d2d", border_window: "#2d2d2d",
        text_primary: "#fafafa", text_body: "#f2f2f2", text_secondary: "#dbdbdb",
        text_muted: "#aeaeae", text_dim: "#aeaeae", text_faint: "#808080",
        accent: "#3b5cf6", accent_text: "#a2bcff", on_accent: "#ffffff", error: "#f17471",
        online: "#6bd586"
    })
    readonly property string sans: "Xcalibur Inter"
    readonly property string mono: "Xcalibur OpenMono"

    property bool statsOpen: true
    property int display: 0
    property int scaling: 0
    property int mode: 0
    property bool muted: false
    property string lastKey: "none yet"

    function toggleGrab() {
        if (WaylandInput.grabbed) WaylandInput.release()
        else WaylandInput.grab(win)
    }

    Shortcut { sequence: "Ctrl+Alt+Shift+G"; onActivated: win.toggleGrab() }
    Shortcut { sequence: "Ctrl+Alt+Shift+S"; onActivated: win.statsOpen = !win.statsOpen }
    Shortcut { sequence: "Ctrl+Alt+Shift+M"; onActivated: win.muted = !win.muted }
    Shortcut {
        sequence: "Ctrl+Alt+Shift+F"
        onActivated: win.visibility = win.visibility === Window.FullScreen ? Window.Windowed : Window.FullScreen
    }
    Shortcut { sequence: "Ctrl+Alt+Shift+Q"; onActivated: Qt.quit() }

    // A segmented control: track in bg_track, the selected segment raised (xxplorer's view switcher).
    component Segmented: Rectangle {
        id: seg
        property var options: []
        property int current: 0
        property string hint: ""
        signal picked(int index)
        implicitWidth: row.implicitWidth + 4
        implicitHeight: 30
        radius: 6
        color: win.c.bg_track
        border.color: win.c.border_default
        Row {
            id: row
            anchors.centerIn: parent
            Repeater {
                model: seg.options
                Rectangle {
                    required property int index
                    required property string modelData
                    width: Math.max(32, label.implicitWidth + 16)
                    height: 24
                    radius: 4
                    color: index === seg.current ? win.c.bg_canvas : "transparent"
                    border.color: index === seg.current ? win.c.border_strong : "transparent"
                    Text {
                        id: label
                        anchors.centerIn: parent
                        text: parent.modelData
                        font.family: win.sans
                        font.pixelSize: 12
                        font.weight: parent.index === seg.current ? Font.Medium : Font.Normal
                        color: parent.index === seg.current ? win.c.text_primary : win.c.text_muted
                    }
                    MouseArea { anchors.fill: parent; onClicked: seg.picked(parent.index) }
                }
            }
        }
    }

    // A 28 px header-bar button; `on` fills it with the accent.
    component Chip: Rectangle {
        id: chip
        property string label: ""
        property string keys: ""
        property bool on: false
        property bool danger: false
        property bool loud: false
        signal clicked()
        implicitWidth: chipRow.implicitWidth + 20
        implicitHeight: 28
        radius: 6
        color: on ? (loud ? win.c.accent : win.c.bg_control_selected) : (hover.containsMouse ? win.c.bg_control : "transparent")
        border.color: on && loud ? win.c.accent : "transparent"
        Row {
            id: chipRow
            anchors.centerIn: parent
            spacing: 6
            Text {
                text: chip.label
                font.family: win.sans
                font.pixelSize: 12
                font.weight: Font.Medium
                color: chip.on && chip.loud ? win.c.on_accent : (chip.danger ? win.c.error : (chip.on ? win.c.text_primary : win.c.text_secondary))
            }
            Text {
                visible: chip.keys !== ""
                text: chip.keys
                font.family: win.mono
                font.pixelSize: 11
                color: chip.on && chip.loud ? win.c.on_accent : win.c.text_faint
            }
        }
        MouseArea { id: hover; anchors.fill: parent; hoverEnabled: true; onClicked: chip.clicked() }
    }

    component WindowControl: Rectangle {
        property string glyph
        signal clicked()
        width: 24; height: 24; radius: 12
        color: ctl.containsMouse ? win.c.bg_control_selected : win.c.bg_control_active
        Text { anchors.centerIn: parent; text: parent.glyph; color: win.c.text_secondary; font.pixelSize: 13 }
        MouseArea { id: ctl; anchors.fill: parent; hoverEnabled: true; onClicked: parent.clicked() }
    }

    Rectangle {
        anchors.fill: parent
        color: "transparent"
        border.color: win.c.border_window
        border.width: win.visibility === Window.FullScreen ? 0 : 1
        z: 10
    }

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: win.visibility === Window.FullScreen ? 0 : 1
        spacing: 0

        // Header bar: the machine, then the session's controls (G4.1).
        Rectangle {
            Layout.fillWidth: true
            Layout.preferredHeight: 48
            visible: win.visibility !== Window.FullScreen
            color: win.c.bg_chrome
            Rectangle { anchors.bottom: parent.bottom; width: parent.width; height: 1; color: win.c.border_default }

            MouseArea {
                anchors.fill: parent
                onPressed: win.startSystemMove()
                onDoubleClicked: win.visibility = win.visibility === Window.Maximized ? Window.Windowed : Window.Maximized
            }

            RowLayout {
                anchors.fill: parent
                anchors.leftMargin: 14
                anchors.rightMargin: 10
                spacing: 8

                Rectangle { width: 8; height: 8; radius: 4; color: win.c.online }
                Text {
                    text: "freya"
                    font.family: win.sans; font.pixelSize: 14; font.weight: Font.DemiBold
                    color: win.c.text_primary
                }
                Text {
                    text: "LAN · direct"
                    font.family: win.mono; font.pixelSize: 12
                    color: win.c.text_faint
                }
                Item { Layout.fillWidth: true }

                Segmented { options: ["1", "2", "All"]; current: win.display; onPicked: (i) => win.display = i }
                Segmented { options: ["Fit", "1:1"]; current: win.scaling; onPicked: (i) => win.scaling = i }
                Segmented { options: ["Work", "Play"]; current: win.mode; onPicked: (i) => win.mode = i }
                Rectangle { width: 1; height: 20; color: win.c.border_default }
                Chip { label: "Grab"; loud: true; on: WaylandInput.grabbed; onClicked: win.toggleGrab() }
                Chip { label: "Stats"; on: win.statsOpen; onClicked: win.statsOpen = !win.statsOpen }
                Chip { label: win.muted ? "Muted" : "Sound"; onClicked: win.muted = !win.muted }
                Chip { label: "Send files…" }
                Chip { label: "Disconnect"; danger: true; onClicked: Qt.quit() }

                Rectangle { width: 1; height: 24; color: win.c.border_default }
                WindowControl { glyph: "–"; onClicked: win.showMinimized() }
                WindowControl {
                    glyph: "□"
                    onClicked: win.visibility = win.visibility === Window.Maximized ? Window.Windowed : Window.Maximized
                }
                WindowControl { glyph: "×"; onClicked: Qt.quit() }
            }
        }

        // The remote desktop, with chrome drawn over it in the same scene.
        Item {
            Layout.fillWidth: true
            Layout.fillHeight: true

            VideoItem {
                id: video
                objectName: "video"
                anchors.fill: parent
                source: win.clip
                focus: true
                Keys.onPressed: (event) => {
                    // On Wayland, nativeScanCode is the evdev code plus 8 (xkb's offset).
                    const mods = []
                    if (event.modifiers & Qt.ControlModifier) mods.push("Ctrl")
                    if (event.modifiers & Qt.AltModifier) mods.push("Alt")
                    if (event.modifiers & Qt.ShiftModifier) mods.push("Shift")
                    if (event.modifiers & Qt.MetaModifier) mods.push("Super")
                    win.lastKey = "evdev " + (event.nativeScanCode - 8) + (mods.length ? " with " + mods.join("+") : "")
                    event.accepted = true
                }
            }

            Text {
                anchors.centerIn: parent
                visible: video.error !== ""
                text: video.error
                color: win.c.error
                font.family: win.sans; font.pixelSize: 14
            }

            // Stats panel (G4.3), as dense as xtop.
            Rectangle {
                visible: win.statsOpen
                anchors.top: parent.top
                anchors.right: parent.right
                anchors.margins: 12
                width: 320
                height: statsColumn.implicitHeight + 20
                radius: 10
                color: Qt.rgba(0.086, 0.086, 0.086, 0.92)
                border.color: win.c.border_default

                Column {
                    id: statsColumn
                    anchors.fill: parent
                    anchors.margins: 10
                    spacing: 3
                    Text {
                        text: "Stream"
                        font.family: win.sans; font.pixelSize: 12; font.weight: Font.Medium
                        color: win.c.text_faint
                    }
                    Repeater {
                        model: [
                            ["video", video.description],
                            ["decode p50 / p95", (video.numbers.decode_p50 ?? 0).toFixed(2) + " / " + (video.numbers.decode_p95 ?? 0).toFixed(2) + " ms"],
                            ["upload+draw p50 / p95", (video.numbers.render_cpu_p50 ?? 0).toFixed(2) + " / " + (video.numbers.render_cpu_p95 ?? 0).toFixed(2) + " ms"],
                            ["GPU p50 / p95", (video.numbers.gpu_p50 ?? 0).toFixed(2) + " / " + (video.numbers.gpu_p95 ?? 0).toFixed(2) + " ms"],
                            ["to screen p50 / p95", (video.numbers.handoff_to_swap_p50 ?? 0).toFixed(1) + " / " + (video.numbers.handoff_to_swap_p95 ?? 0).toFixed(1) + " ms"],
                            ["frame interval p50 / p99", (video.numbers.swap_interval_p50 ?? 0).toFixed(1) + " / " + (video.numbers.swap_interval_p99 ?? 0).toFixed(1) + " ms"],
                            ["shown / dropped", (video.numbers.shown ?? 0) + " / " + (video.numbers.dropped ?? 0)],
                            ["input", WaylandInput.protocols],
                            ["pointer", WaylandInput.locked ? "locked" : "free"],
                            ["shortcuts", WaylandInput.inhibited ? "to freya" : "to this desktop"],
                            ["relative motion", WaylandInput.relativeEvents + " events (" + WaylandInput.relativeX.toFixed(0) + ", " + WaylandInput.relativeY.toFixed(0) + ")"],
                            ["last key", win.lastKey]
                        ]
                        Row {
                            required property var modelData
                            spacing: 8
                            Text {
                                width: 150
                                text: parent.modelData[0]
                                font.family: win.sans; font.pixelSize: 12
                                color: win.c.text_muted
                            }
                            Text {
                                width: 142
                                text: parent.modelData[1]
                                elide: Text.ElideRight
                                font.family: win.mono; font.pixelSize: 12
                                color: win.c.text_body
                            }
                        }
                    }
                }
            }

            // Shown while the keyboard and pointer go to the remote machine (G4.5).
            Rectangle {
                visible: WaylandInput.grabbed
                anchors.bottom: parent.bottom
                anchors.horizontalCenter: parent.horizontalCenter
                anchors.bottomMargin: 16
                width: grabText.implicitWidth + 24
                height: 30
                radius: 6
                color: Qt.rgba(0.086, 0.086, 0.086, 0.92)
                border.color: win.c.accent
                Text {
                    id: grabText
                    anchors.centerIn: parent
                    text: "Keyboard and pointer go to freya · Ctrl+Alt+Shift+G releases"
                    font.family: win.sans; font.pixelSize: 12
                    color: win.c.accent_text
                }
            }
            Rectangle {
                visible: WaylandInput.grabbed && win.visibility === Window.FullScreen
                anchors.top: parent.top
                width: parent.width
                height: 2
                color: win.c.accent
            }
        }

        // Status bar (xxplorer's 28 px path bar).
        Rectangle {
            Layout.fillWidth: true
            Layout.preferredHeight: 28
            visible: win.visibility !== Window.FullScreen
            color: win.c.bg_toolbar
            Rectangle { anchors.top: parent.top; width: parent.width; height: 1; color: win.c.border_default }
            Text {
                anchors.left: parent.left
                anchors.leftMargin: 12
                anchors.verticalCenter: parent.verticalCenter
                text: video.description + " · " + video.summary
                font.family: win.mono; font.pixelSize: 12
                color: win.c.text_muted
            }
            Text {
                anchors.right: parent.right
                anchors.rightMargin: 12
                anchors.verticalCenter: parent.verticalCenter
                text: WaylandInput.grabbed ? "keys → freya" : "keys → this desktop"
                font.family: win.mono; font.pixelSize: 12
                color: WaylandInput.grabbed ? win.c.accent : win.c.text_faint
            }
        }
    }

    // Edges for resizing the frameless window.
    component Edge: MouseArea {
        property int edges
        onPressed: win.startSystemResize(edges)
    }
    Edge { edges: Qt.LeftEdge; anchors { left: parent.left; top: parent.top; bottom: parent.bottom } width: 5; cursorShape: Qt.SizeHorCursor }
    Edge { edges: Qt.RightEdge; anchors { right: parent.right; top: parent.top; bottom: parent.bottom } width: 5; cursorShape: Qt.SizeHorCursor }
    Edge { edges: Qt.BottomEdge; anchors { left: parent.left; right: parent.right; bottom: parent.bottom } height: 5; cursorShape: Qt.SizeVerCursor }
    Edge { edges: Qt.RightEdge | Qt.BottomEdge; anchors { right: parent.right; bottom: parent.bottom } width: 10; height: 10; cursorShape: Qt.SizeFDiagCursor }
}

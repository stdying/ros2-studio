import QtQuick
import QtQuick.Controls

// Main window. Backend objects are created here once; child components get the objects
// they need through `required property`, and all wiring between components lives here.
// Skeleton only: the shell (navigation, Dock layout, status bar, timeline) is P3-03.
ApplicationWindow {
    id: win
    width: 1280
    height: 800
    visible: true
    title: "ROS2 Studio"

    readonly property bool dark: palette.window.hslLightness < 0.5
    readonly property color cMuted: dark ? "#8c8c8c" : "#6e6e6e"

    Label {
        anchors.centerIn: parent
        text: "ROS2 Studio"
        color: win.cMuted
        font.pixelSize: 15
    }
}

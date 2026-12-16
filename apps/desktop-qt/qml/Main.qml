pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import Ros2Studio

// Main window: the shell (spec §13.2). Adapter objects are created here once; child items
// get the objects they need through `required property`, and all wiring between them
// lives here. The frame timer drives every adapter's `tick()` (spec §7.2).
ApplicationWindow {
    id: win
    width: 1280
    height: 800
    visible: true
    title: "ROS2 Studio"

    // Opens `topic` of `sourceId` in the Topic Panel.
    function showTopic(sourceId, topic) {
        topicView.show(sourceId, topic)
        dock.currentIndex = 0
    }

    ConnectionController {
        id: connections
        onStateChanged: (sourceId, state, error) => {
            statusBar.show(sourceId + ": " + state + (error !== "" ? " (" + error + ")" : ""))
        }
    }
    NodeListModel {
        id: nodes
    }
    TopicListModel {
        id: topics
    }
    // The Panels' adapter objects (P3: one of each, single-Panel layout).
    TopicPanelModel {
        id: topicPanel
    }
    ValueTreeModel {
        id: valueTree
        panel: topicPanel.handle
    }
    // The Topic Panel's topic chooser filters its own list.
    TopicListModel {
        id: panelTopics
    }
    GraphPanelModel {
        id: graphPanel
    }

    // One frame: the services' background results, then the lists (one commit each).
    Timer {
        interval: 16
        running: true
        repeat: true
        onTriggered: {
            connections.tick()
            nodes.tick()
            topics.tick()
            panelTopics.tick()
            // The value tree after its Topic Panel: it shows what the panel picked this frame.
            topicPanel.tick()
            valueTree.tick()
            graphPanel.tick()
        }
    }

    RowLayout {
        anchors.fill: parent
        spacing: 0

        NavBar {
            id: nav
            Layout.fillHeight: true
        }

        SplitView {
            Layout.fillWidth: true
            Layout.fillHeight: true
            orientation: Qt.Horizontal

            StackLayout {
                SplitView.preferredWidth: 420
                SplitView.minimumWidth: 240
                currentIndex: nav.currentKey === "connections" ? 0 : nav.currentKey === "graph" ? 1 : 2

                ConnectionsPage {
                    controller: connections
                    onAddRequested: connectDialog.open()
                }
                GraphLists {
                    nodes: nodes
                    topics: topics
                    onTopicActivated: (sourceId, topic) => win.showTopic(sourceId, topic)
                }
                Pane {
                    Label {
                        anchors.centerIn: parent
                        width: parent.width - 20
                        horizontalAlignment: Text.AlignHCenter
                        wrapMode: Text.WordWrap
                        opacity: 0.6
                        text: qsTr("%1: not available yet.").arg(nav.entries[nav.currentIndex].title)
                    }
                }
            }

            DockArea {
                id: dock
                SplitView.fillWidth: true
                titles: [qsTr("Topic"), qsTr("Graph")]

                TopicPanel {
                    id: topicView
                    panel: topicPanel
                    tree: valueTree
                    topics: panelTopics
                }
                GraphPanel {
                    panel: graphPanel
                    onTopicActivated: (sourceId, topic) => win.showTopic(sourceId, topic)
                }
            }
        }
    }

    footer: ColumnLayout {
        spacing: 0
        TimelineBar {
            Layout.fillWidth: true
        }
        StatusBar {
            id: statusBar
            Layout.fillWidth: true
            controller: connections
            onConnectionClicked: nav.currentIndex = 0
        }
    }

    ConnectDialog {
        id: connectDialog
        controller: connections
        anchors.centerIn: parent
    }
}

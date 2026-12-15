pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls

// Picks a topic from a list model with the roles `name`, `typeName` and `sourceId`
// (Component, spec §11.1: own properties only). Typing emits `filterEdited`, so the owner
// can filter the model; choosing a row emits `topicSelected`. `typeName` restricts the
// choice to one message type (empty: any).
Control {
    id: root

    property var model
    property string typeName: ""
    property string placeholderText: qsTr("Topic…")
    // The chosen topic.
    property string topic: ""
    property string topicType: ""
    property string sourceId: ""

    signal filterEdited(string text)
    signal topicSelected(string sourceId, string topic, string typeName)

    // The row the keyboard is on, if it may be chosen: { sourceId, name, typeName }.
    property var highlighted: null

    // Moves the keyboard row by `delta`, over rows of other types.
    function step(delta) {
        for (let i = list.currentIndex + delta; i >= 0 && i < list.count; i += delta) {
            const item = list.itemAtIndex(i)
            if (item === null || item.allowed) {
                list.currentIndex = i
                return
            }
        }
    }

    function choose(row) {
        root.topic = row.name
        root.topicType = row.typeName
        root.sourceId = row.sourceId
        root.topicSelected(row.sourceId, row.name, row.typeName)
        popup.close()
    }

    implicitWidth: 260
    implicitHeight: field.implicitHeight

    contentItem: TextField {
        id: field
        placeholderText: root.placeholderText
        text: root.topic
        onTextEdited: {
            root.filterEdited(text)
            popup.open()
        }
        onActiveFocusChanged: if (activeFocus) popup.open()
        Keys.onDownPressed: root.step(1)
        Keys.onUpPressed: root.step(-1)
        Keys.onReturnPressed: if (root.highlighted) root.choose(root.highlighted)
        Keys.onEscapePressed: popup.close()
    }

    Popup {
        id: popup
        y: field.height
        width: Math.max(field.width, 320)
        height: Math.min(list.contentHeight + 2 * padding, 300)
        padding: 1

        ListView {
            id: list
            anchors.fill: parent
            clip: true
            model: root.model
            ScrollBar.vertical: ScrollBar {}

            delegate: ItemDelegate {
                id: choice
                required property string name
                required property string typeName
                required property string sourceId
                required property int index
                readonly property bool allowed: root.typeName === "" || typeName === root.typeName
                width: list.width
                height: allowed ? implicitHeight : 0
                visible: allowed
                highlighted: current
                text: name + "  [" + typeName + "]  " + sourceId

                readonly property var row: ({ sourceId: sourceId, name: name, typeName: typeName })
                readonly property bool current: ListView.isCurrentItem

                function remember() {
                    if (current)
                        root.highlighted = allowed ? row : null
                }

                onCurrentChanged: remember()
                onAllowedChanged: remember()
                Component.onCompleted: remember()
                onClicked: root.choose(row)
            }
        }
    }
}

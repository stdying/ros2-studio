pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// A table over any list model (Component, spec §11.1: own properties only). Columns name
// the model's roles; clicking a sortable header asks for another order (`sortRequested`),
// the owner sorts the model. Rows whose `dimRole` is false are shown faded (e.g. data of a
// disconnected source).
//
//   columns: [{ role: "name", title: "Name", width: 200, sortable: true }, ...]
//   (the last column takes the remaining width; `format: v => text` formats a value)
Item {
    id: root

    property var model
    property var columns: []
    // The column the model is sorted by (a role) and the direction, for the header arrow.
    property string sortColumn: ""
    property bool sortDescending: false
    property string dimRole: ""
    // The selected row; it moves with its entity when rows are inserted or removed above.
    property alias currentRow: view.currentIndex
    // Keep the newest rows in view while scrolled to the end (rows appended at the tail).
    property bool followTail: false
    readonly property int rowHeight: 24
    readonly property alias count: view.count

    signal sortRequested(string column, bool descending)
    signal activated(int row)
    // The user clicked a row.
    signal picked(int row)

    // The roles of row `row` (as the delegate sees them), if it is shown.
    function rowData(row) {
        const item = view.itemAtIndex(row)
        return item === null ? null : item.model
    }

    function columnWidth(i) {
        if (i < columns.length - 1)
            return columns[i].width || 120
        let used = 0
        for (let j = 0; j < columns.length - 1; ++j)
            used += columns[j].width || 120
        return Math.max(columns[i].width || 60, view.width - used)
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        Row {
            id: header
            Layout.fillWidth: true
            Repeater {
                model: root.columns
                delegate: ItemDelegate {
                    id: head
                    required property var modelData
                    required property int index
                    width: root.columnWidth(index)
                    height: root.rowHeight
                    padding: 4
                    enabled: head.modelData.sortable === true
                    contentItem: Label {
                        text: head.modelData.title
                              + (root.sortColumn === head.modelData.role ? (root.sortDescending ? " ▼" : " ▲") : "")
                        font.bold: true
                        elide: Text.ElideRight
                        // Not faded when the column cannot be sorted.
                        color: root.palette.windowText
                    }
                    onClicked: root.sortRequested(head.modelData.role,
                                                  root.sortColumn === head.modelData.role ? !root.sortDescending : false)
                }
            }
        }

        Rectangle {
            Layout.fillWidth: true
            implicitHeight: 1
            color: palette.mid
        }

        ListView {
            id: view
            objectName: "rows"
            Layout.fillWidth: true
            Layout.fillHeight: true
            clip: true
            model: root.model
            boundsBehavior: Flickable.StopAtBounds
            currentIndex: -1
            ScrollBar.vertical: ScrollBar {
                id: bar
            }

            // Whether the user left the view at its end (new rows then scroll into view).
            property bool atTail: true
            onAtYEndChanged: if (moving || bar.pressed) atTail = atYEnd
            onMovementEnded: atTail = atYEnd

            // Rows appended to a full list leave `count` unchanged: follow the insertions.
            function follow() {
                if (root.followTail && atTail)
                    Qt.callLater(positionViewAtEnd)
            }
            Connections {
                target: root.model
                ignoreUnknownSignals: true
                function onRowsInserted() { view.follow() }
                function onModelReset() { view.follow() }
            }

            delegate: ItemDelegate {
                id: row
                required property var model
                required property int index
                width: view.width
                height: root.rowHeight
                padding: 0
                highlighted: ListView.isCurrentItem
                opacity: root.dimRole === "" || row.model[root.dimRole] ? 1.0 : 0.5
                onClicked: {
                    view.currentIndex = index
                    root.picked(index)
                }
                onDoubleClicked: root.activated(index)

                contentItem: Row {
                    Repeater {
                        model: root.columns
                        delegate: Label {
                            id: cell
                            required property var modelData
                            required property int index
                            width: root.columnWidth(index)
                            height: root.rowHeight
                            leftPadding: 4
                            rightPadding: 4
                            verticalAlignment: Text.AlignVCenter
                            elide: Text.ElideRight
                            text: {
                                const v = row.model[cell.modelData.role]
                                if (v === undefined || v === null)
                                    return ""
                                return cell.modelData.format ? cell.modelData.format(v) : String(v)
                            }
                        }
                    }
                }
            }
        }
    }
}

pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// A tree over a list model of its visible rows (Component, spec §11.1: own properties
// only). Every row has the roles `depth`, `expandable` and `expanded`; the owner expands or
// collapses a row when asked (`toggled`) and its model inserts or removes the rows below.
// Columns name roles as in DataTable; the first is indented by depth and carries the
// expander. Rows whose `dimRole` is false are faded.
//
//   columns: [{ role: "name", title: "Name", width: 200 }, ...]
//   (the last column takes the remaining width; `format: v => text` formats a value)
//
// Mouse: the arrow or a double click toggles; a double click on a leaf activates. Keys:
// Right expands, Left collapses, Return activates.
Item {
    id: root

    property var model
    property var columns: []
    property string dimRole: ""
    property bool showHeader: true
    // The selected row (the owner may set -1 to clear it).
    property alias currentRow: view.currentIndex
    readonly property alias count: view.count
    readonly property int rowHeight: 22
    readonly property int indent: 14

    signal toggled(int row)
    signal activated(int row)
    // The user picked a row (click or keys).
    signal picked(int row)

    function columnWidth(i) {
        if (i < columns.length - 1)
            return columns[i].width || 120
        let used = 0
        for (let j = 0; j < columns.length - 1; ++j)
            used += columns[j].width || 120
        return Math.max(columns[i].width || 60, view.width - used)
    }

    function rowData(row) {
        const item = view.itemAtIndex(row)
        return item === null ? null : item.model
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        Row {
            visible: root.showHeader
            Layout.fillWidth: true
            Repeater {
                model: root.columns
                delegate: Label {
                    required property var modelData
                    required property int index
                    width: root.columnWidth(index)
                    height: root.rowHeight
                    leftPadding: 4
                    verticalAlignment: Text.AlignVCenter
                    text: modelData.title
                    font.bold: true
                    elide: Text.ElideRight
                }
            }
        }

        Rectangle {
            visible: root.showHeader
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
            keyNavigationEnabled: true
            ScrollBar.vertical: ScrollBar {}

            onCurrentIndexChanged: if (activeFocus) root.picked(currentIndex)
            Keys.onRightPressed: {
                const d = root.rowData(currentIndex)
                if (d !== null && d.expandable && !d.expanded)
                    root.toggled(currentIndex)
            }
            Keys.onLeftPressed: {
                const d = root.rowData(currentIndex)
                if (d !== null && d.expandable && d.expanded)
                    root.toggled(currentIndex)
            }
            Keys.onReturnPressed: if (currentIndex >= 0) root.activated(currentIndex)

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
                    view.forceActiveFocus()
                    view.currentIndex = index
                    root.picked(index)
                }
                onDoubleClicked: {
                    // The arrow toggles on each tap already.
                    const onArrow = row.pressX < row.model.depth * root.indent + 18
                    if (row.model.expandable && !onArrow)
                        root.toggled(index)
                    else if (!row.model.expandable)
                        root.activated(index)
                }

                contentItem: Row {
                    Repeater {
                        model: root.columns
                        delegate: Item {
                            id: cell
                            required property var modelData
                            required property int index
                            readonly property int inset: index === 0 ? row.model.depth * root.indent : 0
                            width: root.columnWidth(index)
                            height: root.rowHeight
                            clip: true

                            Label {
                                id: expander
                                objectName: "expander"
                                visible: cell.index === 0
                                x: cell.inset + 2
                                width: 14
                                height: root.rowHeight
                                verticalAlignment: Text.AlignVCenter
                                text: row.model.expandable ? (row.model.expanded ? "▾" : "▸") : ""
                                TapHandler {
                                    enabled: row.model.expandable
                                    onTapped: root.toggled(row.index)
                                }
                            }
                            Label {
                                x: cell.index === 0 ? expander.x + expander.width : 4
                                width: parent.width - x - 4
                                height: root.rowHeight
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
}

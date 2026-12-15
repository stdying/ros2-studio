pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls

// A tree over any tree model (Component, spec §11.1: own properties only): the text of
// each item is its `textRole`; activating an item (double click, Enter) emits `activated`
// with its model index.
TreeView {
    id: root

    property string textRole: "display"

    signal activated(var index)

    clip: true
    boundsBehavior: Flickable.StopAtBounds
    ScrollBar.vertical: ScrollBar {}

    delegate: TreeViewDelegate {
        id: item

        contentItem: Label {
            text: {
                const v = item.model[root.textRole]
                return v === undefined || v === null ? "" : String(v)
            }
            elide: Text.ElideRight
        }
        onDoubleClicked: root.activated(root.index(item.row, 0))
        Keys.onReturnPressed: root.activated(root.index(item.row, 0))
    }
}

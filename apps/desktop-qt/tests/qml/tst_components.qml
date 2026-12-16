import QtQuick
import QtQuick.Controls
import QtTest
import "../../qml/components"

// The Components (spec §11.1) on their own: no service and no adapter object exists here,
// only plain list models, so each one depends on its own properties alone. Run with
// `qmltestrunner -input apps/desktop-qt/tests/qml` (needs Qt 6.12; see the P3-03 record).
Item {
    id: root
    width: 800
    height: 600

    ListModel {
        id: topics
        ListElement { name: "/chatter"; typeName: "std_msgs/msg/String"; sourceId: "agent:r1"; connected: true }
        ListElement { name: "/cmd_vel"; typeName: "geometry_msgs/msg/Twist"; sourceId: "agent:r1"; connected: false }
        ListElement { name: "/scan"; typeName: "sensor_msgs/msg/LaserScan"; sourceId: "agent:r2"; connected: true }
    }

    StatusBadge {
        id: badge
    }

    DataTable {
        id: table
        width: 600
        height: 300
        model: topics
        dimRole: "connected"
        sortColumn: "name"
        columns: [
            { role: "name", title: "Topic", width: 200, sortable: true },
            { role: "typeName", title: "Type", width: 200 },
            { role: "sourceId", title: "Source", width: 100 }
        ]
    }

    TopicSelector {
        id: selector
        y: 320
        model: topics
    }

    // The visible rows of a tree: `a` expanded (children `a0`, `a1`), `b` collapsed, `c` a leaf.
    ListModel {
        id: treeRows
        ListElement { name: "a"; value: ""; depth: 0; expandable: true; expanded: true }
        ListElement { name: "a0"; value: "1"; depth: 1; expandable: false; expanded: false }
        ListElement { name: "a1"; value: "2"; depth: 1; expandable: false; expanded: false }
        ListElement { name: "b"; value: ""; depth: 0; expandable: true; expanded: false }
        ListElement { name: "c"; value: "3.5"; depth: 0; expandable: false; expanded: false }
    }

    Tree {
        id: tree
        y: 360
        width: 300
        height: 200
        model: treeRows
        showHeader: false
        columns: [
            { role: "name", title: "Field", width: 150 },
            { role: "value", title: "Value", width: 150, format: v => v === "" ? "" : "= " + v }
        ]
    }

    SignalSpy {
        id: toggleSpy
        target: tree
        signalName: "toggled"
    }

    SignalSpy {
        id: activateSpy
        target: tree
        signalName: "activated"
    }

    SignalSpy {
        id: sortSpy
        target: table
        signalName: "sortRequested"
    }

    SignalSpy {
        id: filterSpy
        target: selector
        signalName: "filterEdited"
    }

    SignalSpy {
        id: selectSpy
        target: selector
        signalName: "topicSelected"
    }

    TestCase {
        name: "Components"
        when: windowShown

        function test_status_badge_colors() {
            const colors = {}
            for (const s of ["live", "syncing", "reconnecting", "unauthorized", "disconnected"]) {
                badge.status = s
                colors[s] = badge.color.toString()
            }
            compare(badge.text, "disconnected", "the text follows the status")
            verify(colors.live !== colors.syncing && colors.syncing !== colors.reconnecting
                   && colors.reconnecting !== colors.unauthorized && colors.unauthorized !== colors.disconnected)
        }

        function test_data_table_rows_sort_and_dimming() {
            const view = findChild(table, "rows")
            verify(view !== null)
            tryCompare(view, "count", 3)
            // Clicking the sorted column asks for the other direction; another sortable
            // column starts ascending; unsortable headers do nothing.
            mouseClick(table, 20, 10)
            compare(sortSpy.count, 1)
            compare(sortSpy.signalArguments[0][0], "name")
            compare(sortSpy.signalArguments[0][1], true)
            mouseClick(table, 220, 10)
            compare(sortSpy.count, 1)
            // The row of a disconnected source is faded.
            const second = view.itemAtIndex(1)
            const first = view.itemAtIndex(0)
            verify(second.opacity < first.opacity)
            // The selection follows its row when rows are inserted above it.
            mouseClick(table, 50, 24 + 1 + 24 * 1 + 10)
            compare(table.currentRow, 1)
            topics.insert(0, { name: "/a", typeName: "x/msg/A", sourceId: "agent:r1", connected: true })
            tryCompare(table, "currentRow", 2)
            topics.remove(0)
            tryCompare(table, "currentRow", 1)
            // Double click activates.
            const spy = createTemporaryObject(spyComponent, root, { target: table, signalName: "activated" })
            mouseDoubleClickSequence(table, 50, 24 + 1 + 24 * 2 + 10)
            compare(spy.count, 1)
            compare(spy.signalArguments[0][0], 2)
        }

        function test_topic_selector_filters_and_selects() {
            const field = selector.contentItem
            field.forceActiveFocus()
            keyClick(Qt.Key_S)
            compare(filterSpy.count, 1)
            compare(filterSpy.signalArguments[0][0], "s")
            keyClick(Qt.Key_Down)
            keyClick(Qt.Key_Return)
            compare(selectSpy.count, 1)
            compare(selector.topic, selectSpy.signalArguments[0][1])
            compare(selector.sourceId, selectSpy.signalArguments[0][0])
            // Restricted to one type: the keyboard row cannot rest on another type, and the
            // row it is on (of another type) cannot be chosen.
            selector.typeName = "sensor_msgs/msg/LaserScan"
            field.forceActiveFocus()
            keyClick(Qt.Key_Return)
            compare(selectSpy.count, 1)
            keyClick(Qt.Key_Up)
            keyClick(Qt.Key_Return)
            compare(selectSpy.count, 1, "nothing above is of the type")
            keyClick(Qt.Key_Down)
            keyClick(Qt.Key_Return)
            compare(selectSpy.count, 2)
            compare(selector.topicType, "sensor_msgs/msg/LaserScan")
        }

        function test_tree_indents_toggles_and_activates() {
            const view = findChild(tree, "rows")
            tryCompare(view, "count", 5)
            const first = view.itemAtIndex(0)
            const child = view.itemAtIndex(1)
            // Children are indented, the expander shows the state, `format` formats.
            const expanders = [first, child].map(item => findChild(item, "expander"))
            verify(expanders[1].x > expanders[0].x)
            compare(expanders[0].text, "▾")
            compare(findChild(view.itemAtIndex(3), "expander").text, "▸")
            compare(expanders[1].text, "")
            // Tapping the arrow or double clicking an expandable row asks to toggle it;
            // double clicking a leaf activates it.
            mouseClick(tree, expanders[0].x + 6, 10)
            compare(toggleSpy.count, 1)
            compare(toggleSpy.signalArguments[0][0], 0)
            mouseDoubleClickSequence(tree, 100, 22 * 3 + 10)
            compare(toggleSpy.count, 2)
            compare(toggleSpy.signalArguments[1][0], 3)
            mouseDoubleClickSequence(tree, 100, 22 * 4 + 10)
            compare(activateSpy.count, 1)
            compare(activateSpy.signalArguments[0][0], 4)
            // Keys: Left collapses an expanded row, Right expands a collapsed one.
            tree.currentRow = 0
            view.forceActiveFocus()
            keyClick(Qt.Key_Left)
            compare(toggleSpy.count, 3)
            keyClick(Qt.Key_Right)
            compare(toggleSpy.count, 3, "already expanded")
            tree.currentRow = 3
            keyClick(Qt.Key_Right)
            compare(toggleSpy.count, 4)
            compare(tree.rowData(4).value, "3.5")
            // A double click on the arrow is two taps: two toggles, not a third from the row.
            toggleSpy.clear()
            mouseDoubleClickSequence(tree, expanders[0].x + 6, 10)
            compare(toggleSpy.count, 2)
        }

        function test_data_table_formats_and_reports_clicks() {
            const view = findChild(table, "rows")
            tryCompare(view, "count", 3)
            const spy = createTemporaryObject(spyComponent, root, { target: table, signalName: "picked" })
            mouseClick(table, 50, 24 + 1 + 10)
            compare(spy.count, 1)
            compare(spy.signalArguments[0][0], 0)
            compare(table.rowData(2).name, "/scan")
        }
    }

    Component {
        id: spyComponent
        SignalSpy {}
    }
}

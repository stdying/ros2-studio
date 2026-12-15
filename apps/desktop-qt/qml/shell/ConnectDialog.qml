pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls
import QtQuick.Dialogs
import QtQuick.Layouts

// Adds a connection: an Agent by address (and token), or a fake Agent run from a script.
// `controller` is the ConnectionController; the dialog stays open with the error when the
// connection cannot be added.
Dialog {
    id: root

    required property var controller

    title: qsTr("Add connection")
    modal: true
    standardButtons: Dialog.Ok | Dialog.Cancel
    width: 460

    // Reopened after a failure: the error stays.
    property bool failed: false

    onAboutToShow: {
        if (!failed)
            error.text = ""
        failed = false
    }

    // `accepted` is emitted before the dialog closes: open it again once it has.
    onAccepted: {
        const ok = agentMode.checked
                 ? root.controller.connectAgent(address.text, token.text)
                 : root.controller.connectFake(script.text)
        if (!ok) {
            error.text = root.controller.errorString
            root.failed = true
            Qt.callLater(root.open)
        }
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 8

        RowLayout {
            RadioButton {
                id: agentMode
                text: qsTr("Agent")
                checked: true
            }
            RadioButton {
                text: qsTr("Fake Agent (script)")
            }
        }

        GridLayout {
            visible: agentMode.checked
            columns: 2
            Layout.fillWidth: true
            Label {
                text: qsTr("Address")
            }
            TextField {
                id: address
                Layout.fillWidth: true
                text: "http://127.0.0.1:50151"
                selectByMouse: true
                onAccepted: root.accept()
            }
            Label {
                text: qsTr("Token")
            }
            TextField {
                id: token
                Layout.fillWidth: true
                echoMode: TextInput.Password
                placeholderText: qsTr("none")
                onAccepted: root.accept()
            }
        }

        RowLayout {
            visible: !agentMode.checked
            Layout.fillWidth: true
            TextField {
                id: script
                Layout.fillWidth: true
                placeholderText: qsTr("Script file (.json)")
                selectByMouse: true
                onAccepted: root.accept()
            }
            Button {
                text: qsTr("Browse…")
                onClicked: files.open()
            }
        }

        Label {
            id: error
            visible: text !== ""
            color: "#d0453a"
            wrapMode: Text.WordWrap
            Layout.fillWidth: true
        }
    }

    FileDialog {
        id: files
        title: qsTr("Fake Agent script")
        nameFilters: [qsTr("Scripts (*.json)"), qsTr("All files (*)")]
        onAccepted: script.text = selectedFile
    }
}

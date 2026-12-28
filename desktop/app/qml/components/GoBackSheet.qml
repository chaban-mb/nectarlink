// SPDX-License-Identifier: GPL-3.0-or-later
// Additional permission: LICENSES/APP-STORE-EXCEPTION.md
import QtQuick
import app.nectarlink

// Asks before NectarLink goes back to the version before, and says what that
// leaves out.
Sheet {
    id: sheet
    // "everything", "copy" or "nothing" (Updater.goBackAsked).
    property string keeps: "everything"
    readonly property bool can: keeps !== "nothing"

    cardWidth: 420
    Column {
        width: parent.width
        spacing: 16
        Txt {
            width: parent.width
            text: sheet.can ? qsTr("Go back to %1?").arg(Updater.goBackTo)
                            : qsTr("Can't go back to %1").arg(Updater.goBackTo)
            role: "headline"
            wrapMode: Text.WordWrap
        }
        Txt {
            objectName: "goBackDetail"
            width: parent.width
            muted: true
            wrapMode: Text.WordWrap
            text: sheet.keeps === "everything"
                  ? qsTr("Your data stays as it is. NectarLink closes and reopens by itself.")
                  : sheet.keeps === "copy"
                  ? qsTr("It can't use the data of this version, so it goes back to a copy from before the update. Devices paired since, history since then and chats from your phone's apps won't be there. What's waiting to be sent is paused.")
                  : qsTr("It can't use the data of this version, and there's no copy from before the update.")
        }
        Row {
            anchors.right: parent.right
            spacing: 10
            Button {
                variant: "text"
                text: sheet.can ? qsTr("Cancel") : qsTr("OK")
                onClicked: sheet.close()
            }
            Button {
                objectName: "goBackConfirm"
                visible: sheet.can
                variant: "fill"
                text: qsTr("Go back")
                onClicked: {
                    sheet.close()
                    Updater.goBack()
                }
            }
        }
    }
}

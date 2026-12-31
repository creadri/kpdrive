// The account and log window, laid out like System Settings: a sidebar of
// pages on the left, the page on the right. Plain strings rather than i18n():
// that call comes from KDE's localization context, which a cxx-qt engine does
// not install.
import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Layouts
import QtQuick.Dialogs
import org.kde.kirigami as Kirigami
import org.kde.kirigami.dialogs as KirigamiDialogs
import be.otterit.kpdrive

Kirigami.ApplicationWindow {
    id: root

    title: "Proton Drive"
    width: Kirigami.Units.gridUnit * 52
    height: Kirigami.Units.gridUnit * 36
    minimumWidth: Kirigami.Units.gridUnit * 36
    minimumHeight: Kirigami.Units.gridUnit * 26

    // The page title band below is drawn here; Kirigami's own header would
    // only add an empty band above it.
    pageStack.globalToolBar.style: Kirigami.ApplicationHeaderStyle.None

    FolderDialog {
        id: folderDialog
        title: backend.i18n("Choose the Proton Drive folder")
        currentFolder: root.folderUrl(backend.syncFolder)
        onAccepted: root.chooseFolder(root.urlPath(selectedFolder))
    }

    FolderDialog {
        id: photosDialog
        title: backend.i18n("Choose where Proton Photos are downloaded")
        currentFolder: root.folderUrl(backend.photosFolder)
        onAccepted: backend.changePhotosFolder(root.urlPath(selectedFolder))
    }

    FolderDialog {
        id: ingestDialog
        title: backend.i18n("Choose the folder to upload photos from")
        currentFolder: root.folderUrl(backend.ingestFolder)
        onAccepted: backend.changeIngestFolder(root.urlPath(selectedFolder))
    }

    FolderDialog {
        id: backupDialog
        title: backend.i18n("Choose where backups are kept")
        currentFolder: root.folderUrl(backend.backupFolder)
        onAccepted: backend.changeBackupFolder(root.urlPath(selectedFolder))
    }

    // The same question the CLI asks, with the same two answers.
    KirigamiDialogs.PromptDialog {
        id: occupiedPrompt

        property string folder: ""

        title: backend.i18n("The folder is not empty")
        standardButtons: Controls.Dialog.NoButton
        customFooterActions: [
            Kirigami.Action {
                text: backend.folderChoices()[0]
                icon.name: "merge"
                onTriggered: {
                    backend.changeSyncFolder(occupiedPrompt.folder, "merge");
                    occupiedPrompt.close();
                }
            },
            Kirigami.Action {
                text: backend.folderChoices()[1]
                icon.name: "edit-move"
                onTriggered: {
                    backend.changeSyncFolder(occupiedPrompt.folder, "rename");
                    occupiedPrompt.close();
                }
            }
        ]
    }

    // Removing an account cannot be undone from here, so it is asked first,
    // saying what stays behind.
    KirigamiDialogs.PromptDialog {
        id: removePrompt

        title: root.plain(root.sub(backend.i18n("Remove {account}?"), "{account}", backend.currentAccount))
        subtitle: root.plain(root.sub(
                  backend.i18n("kpdrive signs this account out and forgets what it synced. The files in {folder} stay where they are."),
                  "{folder}", backend.syncFolder.length > 0 ? backend.syncFolder : backend.i18n("its folder")))
        standardButtons: Controls.Dialog.NoButton
        customFooterActions: [
            Kirigami.Action {
                text: backend.i18n("Remove account")
                icon.name: "edit-delete-remove"
                onTriggered: {
                    backend.removeAccount();
                    removePrompt.close();
                }
            },
            Kirigami.Action {
                text: backend.i18n("Cancel")
                icon.name: "dialog-cancel"
                onTriggered: removePrompt.close()
            }
        ]
    }

    // Offered once a new account is added when autostart is not yet enabled.
    KirigamiDialogs.PromptDialog {
        id: autostartPrompt

        title: backend.i18n("Start Proton Drive automatically?")
        subtitle: backend.i18n("Autostart is not enabled yet. Would you like the sync daemon to start automatically when you log in?")
        standardButtons: Controls.Dialog.NoButton
        customFooterActions: [
            Kirigami.Action {
                text: backend.i18n("Enable autostart")
                icon.name: "system-run"
                onTriggered: {
                    backend.changeAutostart(true);
                    autostartPrompt.close();
                }
            },
            Kirigami.Action {
                text: backend.i18n("Not now")
                icon.name: "dialog-cancel"
                onTriggered: autostartPrompt.close()
            }
        ]
    }

    Backend {
        id: backend

        // Sign-in needs the browser in front more than anything else does.
        onOpenUrlRequested: url => {
            if (root.isSafeUrl(url))
                Qt.openUrlExternally(url);
        }
        onAutostartPromptRequested: autostartPrompt.open()
        onStatusChanged: {
            if (backend.status.length > 0 && !backend.busy)
                statusTimer.restart();
            else
                statusTimer.stop();
        }
    }

    // The daemon has no way to push, so ask it now and then.
    Timer {
        interval: 3000
        running: root.visible
        repeat: true
        triggeredOnStart: true
        onTriggered: backend.refreshSyncStatus()
    }

    // Clears itself rather than carrying a close button: the button would
    // assign visible and break the binding on the message. Stays up while
    // busy (e.g. showing the browser login confirmation code).
    Timer {
        id: statusTimer
        running: backend.status.length > 0 && !backend.busy
        interval: 8000
        onTriggered: backend.status = ""
    }

    // Substitutes a single placeholder without interpreting JS `$` patterns.
    function sub(template, token, value) {
        return template.replace(token, function() { return String(value); });
    }

    // Prevents Qt.AutoText controls (InlineMessage, PromptDialog, CheckDelegate,
    // PlaceholderMessage) from interpreting attacker-controlled markup.
    function plain(s) {
        const text = String(s);
        if (!Qt.mightBeRichText(text))
            return text;
        return "<span>" + text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;") + "</span>";
    }

    function isSafeUrl(url) {
        const u = String(url);
        return u.startsWith("https://") || u.startsWith("file://");
    }

    // Qt asks the compositor for an activation token before handing the URL
    // over, which is what lets the browser raise itself on Wayland. Launching
    // xdg-open directly cannot, so the tab opens behind this window.
    function open(url, what) {
        if (root.isSafeUrl(url) && Qt.openUrlExternally(url))
            backend.status = root.sub(backend.i18n("Opened {what}"), "{what}", what);
        else
            backend.status = root.sub(root.sub(backend.i18n("Could not open {what} ({url})"), "{what}", what), "{url}", url);
    }

    // Folder dialogs speak URLs; the backend wants plain paths.
    function folderUrl(path) {
        return backend.pathToFileUrl(path);
    }
    function urlPath(url) {
        return backend.fileUrlToPath(url.toString());
    }

    // The log is shown as one text block so a selection can run across lines,
    // which means the severity colours have to be markup rather than a
    // property per row. Text read from disk is escaped before it becomes markup.
    function renderLog(lines) {
        const out = [];
        for (let i = 0; i < lines.length; i++) {
            const line = lines[i];
            const safe = line.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
            // Only the lines that need a colour get markup: a span per line
            // costs real memory once a log runs to thousands of them, and the
            // ordinary ones already read as the item's own colour.
            const colour = line.indexOf(" ERROR ") >= 0 ? Kirigami.Theme.negativeTextColor
                         : line.indexOf(" WARN ") >= 0 ? Kirigami.Theme.neutralTextColor
                         : null;
            out.push(colour ? '<span style="color:' + colour + '">' + safe + '</span>' : safe);
        }
        return out.join("<br>");
    }

    // Switching to a folder that already holds files is the user's call, so it
    // is put to them in the words the CLI uses. An empty one needs no asking.
    function chooseFolder(path) {
        const question = backend.folderQuestion(path);
        if (question.length === 0) {
            backend.changeSyncFolder(path, "merge");
            return;
        }
        occupiedPrompt.folder = path;
        occupiedPrompt.subtitle = root.plain(question);
        occupiedPrompt.open();
    }

    function formatSize(bytes) {
        if (!bytes || bytes < 1)
            return "0 GiB";
        const gib = bytes / (1024 * 1024 * 1024);
        if (gib >= 1)
            return gib.toLocaleString(Qt.locale(), "f", 1) + " GiB";
        return (bytes / (1024 * 1024)).toLocaleString(Qt.locale(), "f", 1) + " MiB";
    }

    pageStack.initialPage: Kirigami.Page {
        padding: 0

        RowLayout {
            anchors.fill: parent
            spacing: 0

            // ---- Sidebar ----------------------------------------------------
            Rectangle {
                Layout.fillHeight: true
                Layout.preferredWidth: Kirigami.Units.gridUnit * 13
                Kirigami.Theme.colorSet: Kirigami.Theme.View
                Kirigami.Theme.inherit: false
                color: Kirigami.Theme.backgroundColor

                ColumnLayout {
                    anchors.fill: parent
                    anchors.margins: Kirigami.Units.smallSpacing
                    spacing: Kirigami.Units.smallSpacing

                    // Which account the pages are about. Hidden until there
                    // is one; adding one is the sign-in, whichever account
                    // the browser signs into.
                    RowLayout {
                        Layout.fillWidth: true
                        visible: backend.accounts.length > 0
                        spacing: Kirigami.Units.smallSpacing

                        Controls.ComboBox {
                            id: accountBox
                            Layout.fillWidth: true
                            model: backend.accounts
                            currentIndex: backend.accounts.indexOf(backend.currentAccount)
                            onActivated: index => backend.selectAccount(backend.accounts[index])
                        }
                        Controls.ToolButton {
                            icon.name: "list-add-user"
                            enabled: !backend.busy
                            onClicked: backend.login()
                            Controls.ToolTip.text: backend.i18n("Add account")
                            Controls.ToolTip.visible: hovered
                            Accessible.name: backend.i18n("Add account")
                        }
                    }

                    ListView {
                        id: sidebar
                        Layout.fillWidth: true
                        Layout.fillHeight: true
                        interactive: false
                        clip: true
                        spacing: Kirigami.Units.smallSpacing / 2
                        model: [
                            { name: backend.i18n("Account & activity"), icon: "folder-cloud" },
                            { name: backend.i18n("Settings"), icon: "configure" },
                            { name: backend.i18n("Logs"), icon: "view-history" },
                            { name: backend.i18n("About"), icon: "help-about" },
                        ]
                        delegate: Controls.ItemDelegate {
                            required property var modelData
                            required property int index
                            width: ListView.view.width
                            text: modelData.name
                            icon.name: modelData.icon
                            highlighted: ListView.isCurrentItem
                            onClicked: sidebar.currentIndex = index

                            Rectangle {
                                visible: index === 3 && backend.updateVersion.length > 0
                                anchors.right: parent.right
                                anchors.rightMargin: Kirigami.Units.largeSpacing
                                anchors.verticalCenter: parent.verticalCenter
                                width: Kirigami.Units.smallSpacing * 2
                                height: width
                                radius: width / 2
                                color: ListView.isCurrentItem
                                       ? Kirigami.Theme.highlightedTextColor
                                       : Kirigami.Theme.highlightColor
                            }
                        }
                    }
                }
            }

            Kirigami.Separator { Layout.fillHeight: true }

            // ---- Page -------------------------------------------------------
            ColumnLayout {
                Layout.fillWidth: true
                Layout.fillHeight: true
                spacing: 0

                Kirigami.Heading {
                    Layout.fillWidth: true
                    Layout.margins: Kirigami.Units.largeSpacing
                    Layout.leftMargin: Kirigami.Units.gridUnit
                    level: 2
                    text: sidebar.model[sidebar.currentIndex].name
                }

                Kirigami.Separator { Layout.fillWidth: true }

                // Outcomes of what was just clicked, whichever page it was on.
                Kirigami.InlineMessage {
                    Layout.fillWidth: true
                    Layout.margins: Kirigami.Units.smallSpacing
                    visible: backend.status.length > 0
                    text: root.plain(backend.status)
                    type: Kirigami.MessageType.Information
                }

                StackLayout {
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    currentIndex: sidebar.currentIndex
                    // Networks, power, autostart, and logs can change outside
                    // the window; reload when the tab is shown.
                    onCurrentIndexChanged: {
                        if (currentIndex === 1) {
                            backend.reloadNetworks();
                            backend.reloadPower();
                            backend.reloadAutostart();
                        } else if (currentIndex === 2) {
                            backend.searchLogs(search.text);
                        }
                    }

                    // ---- Account & activity ---------------------------------
                    Controls.ScrollView {
                        id: accountScroll
                        contentWidth: availableWidth

                        ColumnLayout {
                            x: Kirigami.Units.gridUnit
                            width: accountScroll.availableWidth - Kirigami.Units.gridUnit * 2
                            spacing: Kirigami.Units.largeSpacing

                            Item { implicitHeight: Kirigami.Units.smallSpacing }

                            RowLayout {
                                Layout.fillWidth: true
                                spacing: Kirigami.Units.largeSpacing

                                Kirigami.Icon {
                                    source: "folder-cloud"
                                    implicitWidth: Kirigami.Units.iconSizes.huge
                                    implicitHeight: Kirigami.Units.iconSizes.huge
                                }

                                ColumnLayout {
                                    Layout.fillWidth: true
                                    spacing: Kirigami.Units.smallSpacing

                                    Kirigami.Heading {
                                        level: 2
                                        textFormat: Text.PlainText
                                        text: backend.loggedIn || backend.currentAccount.length > 0 ? backend.username : backend.i18n("Not signed in")
                                        elide: Text.ElideRight
                                        Layout.fillWidth: true
                                    }

                                    Controls.Label {
                                        text: backend.loggedIn
                                              ? backend.i18n("Signed in to Proton Drive")
                                              : backend.currentAccount.length > 0
                                                ? backend.i18n("Signed out. Sign in again to resume syncing this account.")
                                                : backend.i18n("Sign in to sync this computer with Proton Drive.")
                                        opacity: 0.7
                                        wrapMode: Text.WordWrap
                                        Layout.fillWidth: true
                                    }
                                }

                                Controls.BusyIndicator {
                                    visible: backend.busy
                                    running: visible
                                }
                            }

                            Kirigami.FormLayout {
                                Layout.fillWidth: true

                                ColumnLayout {
                                    Kirigami.FormData.label: backend.i18n("Storage:")
                                    visible: backend.loggedIn
                                    spacing: Kirigami.Units.smallSpacing

                                    // Drawn rather than Controls.ProgressBar:
                                    // Breeze's version drives an internal
                                    // Repeater off its own width and throws
                                    // "cannot read property of null" in a loop
                                    // when that width is constrained.
                                    Rectangle {
                                        implicitWidth: Kirigami.Units.gridUnit * 16
                                        implicitHeight: Kirigami.Units.gridUnit / 2
                                        radius: height / 2
                                        color: Kirigami.Theme.alternateBackgroundColor

                                        Rectangle {
                                            anchors.left: parent.left
                                            anchors.top: parent.top
                                            anchors.bottom: parent.bottom
                                            width: backend.totalBytes > 0
                                                   ? parent.width * Math.min(1, backend.usedBytes / backend.totalBytes)
                                                   : 0
                                            radius: parent.radius
                                            color: Kirigami.Theme.highlightColor
                                            visible: width > 0
                                        }
                                    }

                                    Controls.Label {
                                        textFormat: Text.PlainText
                                        text: root.sub(root.sub(backend.i18n("{used} of {total} used"),
                                              "{used}", root.formatSize(backend.usedBytes)),
                                              "{total}", root.formatSize(backend.totalBytes))
                                        opacity: 0.7
                                    }
                                }

                                RowLayout {
                                    Kirigami.FormData.label: backend.i18n("Account:")

                                    Controls.Button {
                                        text: backend.loggedIn ? backend.i18n("Sign out") : backend.i18n("Sign in")
                                        icon.name: backend.loggedIn ? "system-log-out" : "key-enter"
                                        enabled: !backend.busy
                                        onClicked: backend.loggedIn ? backend.logout() : backend.login()
                                    }
                                    Controls.Button {
                                        // TRANSLATORS: button that reloads the account details from Proton
                                        text: backend.i18n("Refresh")
                                        icon.name: "view-refresh"
                                        visible: backend.loggedIn
                                        enabled: !backend.busy
                                        onClicked: backend.refresh()
                                    }
                                    Controls.Button {
                                        text: backend.i18n("Remove account…")
                                        icon.name: "list-remove-user"
                                        visible: backend.currentAccount.length > 0
                                        enabled: !backend.busy
                                        onClicked: removePrompt.open()
                                    }
                                }

                                RowLayout {
                                    Kirigami.FormData.label: backend.i18n("On the web:")

                                    Controls.Button {
                                        text: backend.i18n("Drive on the web")
                                        icon.name: "internet-services"
                                        onClicked: root.open("https://drive.proton.me/", backend.i18n("Proton Drive in your browser"))
                                    }
                                    Controls.Button {
                                        text: backend.i18n("Proton account")
                                        icon.name: "system-users"
                                        onClicked: root.open("https://account.proton.me/", backend.i18n("your Proton account in your browser"))
                                    }
                                }

                                Kirigami.Separator {
                                    Kirigami.FormData.isSection: true
                                    Kirigami.FormData.label: backend.i18n("Activity")
                                }

                                // What the sync daemon is doing. It is a
                                // separate process, so without this the window
                                // can only guess.
                                RowLayout {
                                    Kirigami.FormData.label: backend.i18n("Sync:")
                                    spacing: Kirigami.Units.smallSpacing

                                    Kirigami.Icon {
                                        Layout.alignment: Qt.AlignTop
                                        implicitWidth: Kirigami.Units.iconSizes.small
                                        implicitHeight: Kirigami.Units.iconSizes.small
                                        source: backend.syncPaused ? "media-playback-pause"
                                              : backend.syncFailed ? "data-error"
                                              : backend.syncOffline || !backend.daemonRunning ? "data-warning"
                                              : backend.syncBusy ? "view-refresh"
                                              : "data-success"
                                    }

                                    Controls.Label {
                                        Layout.maximumWidth: Kirigami.Units.gridUnit * 22
                                        textFormat: Text.PlainText
                                        text: backend.syncStatus
                                        wrapMode: Text.WordWrap
                                    }
                                }

                                RowLayout {
                                    Controls.Button {
                                        text: backend.i18n("Sync now")
                                        icon.name: "view-refresh"
                                        enabled: backend.daemonRunning && !backend.syncBusy && !backend.syncPaused
                                        onClicked: backend.syncNow()
                                    }
                                    // The manual pause only; a network or power
                                    // pause lifts itself when that changes.
                                    Controls.Button {
                                        text: backend.pausedByHand ? backend.i18n("Resume") : backend.i18n("Pause")
                                        icon.name: backend.pausedByHand ? "media-playback-start" : "media-playback-pause"
                                        onClicked: backend.changePaused(!backend.pausedByHand)
                                    }
                                    Controls.Button {
                                        text: backend.i18n("Open folder")
                                        icon.name: "folder-open"
                                        enabled: backend.syncFolder.length > 0
                                        onClicked: root.open(root.folderUrl(backend.syncFolder), backend.i18n("the sync folder"))
                                    }
                                }
                            }
                        }
                    }

                    // ---- Settings -------------------------------------------
                    Controls.ScrollView {
                        id: settingsScroll
                        contentWidth: availableWidth

                        Kirigami.FormLayout {
                            width: settingsScroll.availableWidth

                            // With several accounts, say whose folders these are.
                            Controls.Label {
                                Kirigami.FormData.label: backend.i18n("Account:")
                                visible: backend.accounts.length > 1
                                textFormat: Text.PlainText
                                text: backend.currentAccount
                                font.bold: true
                            }

                            Kirigami.Separator {
                                Kirigami.FormData.isSection: true
                                Kirigami.FormData.label: backend.i18n("Files")
                            }

                            RowLayout {
                                Kirigami.FormData.label: backend.i18n("Sync folder:")

                                Controls.Label {
                                    Layout.maximumWidth: Kirigami.Units.gridUnit * 16
                                    textFormat: Text.PlainText
                                    text: backend.syncFolder.length > 0 ? backend.syncFolder : backend.i18n("nowhere yet")
                                    elide: Text.ElideMiddle
                                    font.family: "monospace"
                                }
                                Controls.Button {
                                    // TRANSLATORS: button that opens a folder picker to sync somewhere else
                                    text: backend.i18n("Change…")
                                    icon.name: "folder-sync"
                                    onClicked: folderDialog.open()
                                }
                            }

                            Controls.Button {
                                Kirigami.FormData.label: backend.i18n("Ignored paths:")
                                // TRANSLATORS: button that opens .protonignore, the list of paths sync leaves alone
                                text: backend.i18n("Ignore file…")
                                icon.name: "document-edit"
                                onClicked: backend.openIgnoreFile()
                            }

                            Kirigami.Separator {
                                Kirigami.FormData.isSection: true
                                Kirigami.FormData.label: backend.i18n("Photos")
                            }

                            ColumnLayout {
                                Kirigami.FormData.label: backend.i18n("Download:")
                                spacing: 0

                                Controls.CheckBox {
                                    text: backend.i18n("Also download Proton Photos")
                                    checked: backend.syncPhotos
                                    onToggled: {
                                        const want = checked;
                                        checked = Qt.binding(function() { return backend.syncPhotos; });
                                        backend.changeSyncPhotos(want);
                                    }
                                }
                                Controls.Label {
                                    Layout.maximumWidth: Kirigami.Units.gridUnit * 22
                                    text: backend.i18n("Your timeline is copied here every half hour. Nothing in Proton Photos is changed or deleted by it.")
                                    wrapMode: Text.WordWrap
                                    opacity: 0.7
                                    font: Kirigami.Theme.smallFont
                                }
                            }

                            RowLayout {
                                Kirigami.FormData.label: backend.i18n("Download folder:")

                                Controls.Label {
                                    Layout.maximumWidth: Kirigami.Units.gridUnit * 16
                                    textFormat: Text.PlainText
                                    text: backend.photosFolder.length > 0 ? backend.photosFolder : backend.i18n("your Pictures folder")
                                    elide: Text.ElideMiddle
                                    font.family: "monospace"
                                }
                                Controls.Button {
                                    text: backend.i18n("Change…")
                                    icon.name: "folder-open"
                                    onClicked: photosDialog.open()
                                }
                            }

                            ColumnLayout {
                                Kirigami.FormData.label: backend.i18n("Upload:")
                                spacing: 0

                                Controls.CheckBox {
                                    text: backend.i18n("Upload photos from a folder")
                                    checked: backend.ingestFolder.length > 0
                                    // Turning it on means picking the folder;
                                    // the box follows the setting, not the click.
                                    onToggled: {
                                        checked = Qt.binding(function() { return backend.ingestFolder.length > 0 })
                                        if (backend.ingestFolder.length > 0)
                                            backend.changeIngestFolder("")
                                        else
                                            ingestDialog.open()
                                    }
                                }
                                Controls.Label {
                                    Layout.maximumWidth: Kirigami.Units.gridUnit * 22
                                    text: backend.i18n("Photos and videos put in this folder go up to Proton Photos within a minute, then leave the folder. Anything that cannot be uploaded stays.")
                                    wrapMode: Text.WordWrap
                                    opacity: 0.7
                                    font: Kirigami.Theme.smallFont
                                }
                            }

                            RowLayout {
                                Kirigami.FormData.label: backend.i18n("Upload folder:")
                                visible: backend.ingestFolder.length > 0

                                Controls.Label {
                                    Layout.maximumWidth: Kirigami.Units.gridUnit * 16
                                    textFormat: Text.PlainText
                                    text: backend.ingestFolder
                                    elide: Text.ElideMiddle
                                    font.family: "monospace"
                                }
                                Controls.Button {
                                    text: backend.i18n("Change…")
                                    icon.name: "folder-open"
                                    onClicked: ingestDialog.open()
                                }
                            }

                            Controls.CheckBox {
                                Kirigami.FormData.label: backend.i18n("After upload:")
                                visible: backend.ingestFolder.length > 0
                                text: backend.i18n("Delete instead of moving to the trash")
                                checked: backend.ingestPermRm
                                onToggled: {
                                    const want = checked;
                                    checked = Qt.binding(function() { return backend.ingestPermRm; });
                                    backend.changeIngestPermRm(want);
                                }
                            }

                            Kirigami.Separator {
                                Kirigami.FormData.isSection: true
                                Kirigami.FormData.label: backend.i18n("Network")
                            }

                            ColumnLayout {
                                Kirigami.FormData.label: backend.i18n("Pause while on:")
                                Kirigami.FormData.labelAlignment: Qt.AlignTop
                                spacing: Kirigami.Units.smallSpacing

                                Controls.Frame {
                                    visible: backend.networks.length > 0
                                    padding: 1
                                    Layout.preferredWidth: Kirigami.Units.gridUnit * 18
                                    Layout.preferredHeight: Math.min(networkList.contentHeight, Kirigami.Units.gridUnit * 10) + padding * 2

                                    ListView {
                                        id: networkList
                                        anchors.fill: parent
                                        clip: true
                                        model: backend.networks
                                        Controls.ScrollBar.vertical: Controls.ScrollBar {}
                                        delegate: Controls.CheckDelegate {
                                            required property string modelData
                                            width: ListView.view.width
                                            text: root.plain(backend.activeNetworks.indexOf(modelData) >= 0
                                                  ? root.sub(backend.i18n("{network} (connected)"), "{network}", modelData)
                                                  : modelData)
                                            checked: backend.pauseNetworks.indexOf(modelData) >= 0
                                            onToggled: {
                                                const want = checked;
                                                checked = Qt.binding(function() { return backend.pauseNetworks.indexOf(modelData) >= 0; });
                                                backend.changeNetworkPause(modelData, want);
                                            }
                                        }
                                    }
                                }

                                Controls.Label {
                                    Layout.maximumWidth: Kirigami.Units.gridUnit * 18
                                    text: backend.networks.length > 0
                                          ? backend.i18n("Syncing pauses while any ticked network is connected, such as a phone's hotspot. A sync already under way finishes first.")
                                          : backend.i18n("NetworkManager lists no networks to choose from.")
                                    wrapMode: Text.WordWrap
                                    opacity: 0.7
                                    font: Kirigami.Theme.smallFont
                                }
                            }

                            Kirigami.Separator {
                                Kirigami.FormData.isSection: true
                                Kirigami.FormData.label: backend.i18n("Power")
                            }

                            ColumnLayout {
                                Kirigami.FormData.label: backend.i18n("Pause while on:")
                                Kirigami.FormData.labelAlignment: Qt.AlignTop
                                spacing: Kirigami.Units.smallSpacing

                                Repeater {
                                    model: [
                                        { name: "ac", text: backend.i18n("AC power") },
                                        { name: "battery", text: backend.i18n("Battery") },
                                        { name: "low_battery", text: backend.i18n("Low battery") }
                                    ]
                                    delegate: Controls.CheckBox {
                                        required property var modelData
                                        // Pausing on battery covers a low one too.
                                        readonly property bool covered: modelData.name === "low_battery"
                                                                        && backend.pausePower.indexOf("battery") >= 0
                                        text: backend.powerNow === modelData.name
                                              ? root.sub(backend.i18n("{power} (now)"), "{power}", modelData.text)
                                              : modelData.text
                                        enabled: !covered
                                        checked: covered || backend.pausePower.indexOf(modelData.name) >= 0
                                        onToggled: {
                                            const want = checked;
                                            checked = Qt.binding(function() { return covered || backend.pausePower.indexOf(modelData.name) >= 0; });
                                            backend.changePowerPause(modelData.name, want);
                                        }
                                    }
                                }

                                Controls.Label {
                                    Layout.maximumWidth: Kirigami.Units.gridUnit * 18
                                    text: backend.i18n("Low battery is the level set in the system's power management settings. A sync already under way finishes first.")
                                    wrapMode: Text.WordWrap
                                    opacity: 0.7
                                    font: Kirigami.Theme.smallFont
                                }
                            }

                            Kirigami.Separator {
                                Kirigami.FormData.isSection: true
                                Kirigami.FormData.label: backend.i18n("Backup")
                            }

                            ColumnLayout {
                                Kirigami.FormData.label: backend.i18n("Back up:")
                                spacing: 0

                                Controls.CheckBox {
                                    text: backend.i18n("Keep a backup of the sync folders")
                                    checked: backend.backupFolder.length > 0
                                    // Turning it on means picking the folder;
                                    // the box follows the setting, not the click.
                                    onToggled: {
                                        checked = Qt.binding(function() { return backend.backupFolder.length > 0 })
                                        if (backend.backupFolder.length > 0)
                                            backend.changeBackupFolder("")
                                        else
                                            backupDialog.open()
                                    }
                                }
                                Controls.Label {
                                    Layout.maximumWidth: Kirigami.Units.gridUnit * 22
                                    text: backend.i18n("Every hour, the files that were changed or deleted since are set aside in the backup folder, where they can be brought back from. Pick a folder outside the sync folders, on another disk if you can.")
                                    wrapMode: Text.WordWrap
                                    opacity: 0.7
                                    font: Kirigami.Theme.smallFont
                                }
                            }

                            RowLayout {
                                Kirigami.FormData.label: backend.i18n("Backup folder:")
                                visible: backend.backupFolder.length > 0

                                Controls.Label {
                                    Layout.maximumWidth: Kirigami.Units.gridUnit * 16
                                    textFormat: Text.PlainText
                                    text: backend.backupFolder
                                    elide: Text.ElideMiddle
                                    font.family: "monospace"
                                }
                                Controls.Button {
                                    text: backend.i18n("Change…")
                                    icon.name: "folder-open"
                                    onClicked: backupDialog.open()
                                }
                            }

                            RowLayout {
                                Kirigami.FormData.label: backend.i18n("Keep old versions for:")
                                visible: backend.backupFolder.length > 0

                                Controls.SpinBox {
                                    from: 1
                                    to: 3650
                                    value: backend.backupDays
                                    onValueModified: backend.changeBackupDays(value)
                                }
                                // TRANSLATORS: after the number in "Keep old versions for: [14] days"
                                Controls.Label { text: backend.i18n("days") }
                            }

                            RowLayout {
                                Kirigami.FormData.label: backend.i18n("This account:")
                                visible: backend.backupFolder.length > 0 && backend.currentAccount.length > 0

                                Controls.Label {
                                    Layout.maximumWidth: Kirigami.Units.gridUnit * 16
                                    textFormat: Text.PlainText
                                    text: backend.backupStatus
                                    elide: Text.ElideRight
                                    color: backend.backupFailed ? Kirigami.Theme.negativeTextColor : Kirigami.Theme.textColor
                                }
                                Controls.Button {
                                    text: backend.i18n("Back up now")
                                    icon.name: "document-save"
                                    enabled: !backend.backingUp
                                    onClicked: backend.backupNow()
                                }
                                Controls.Button {
                                    text: backend.i18n("Open")
                                    icon.name: "document-open-folder"
                                    onClicked: root.open(root.folderUrl(backend.backupStore), backend.i18n("the backup folder"))
                                }
                            }

                            Kirigami.Separator {
                                Kirigami.FormData.isSection: true
                                Kirigami.FormData.label: backend.i18n("Startup")
                            }

                            ColumnLayout {
                                Kirigami.FormData.label: backend.i18n("Autostart:")
                                spacing: 0

                                Controls.CheckBox {
                                    text: backend.i18n("Start the sync daemon automatically when you log in")
                                    checked: backend.autostart
                                    onToggled: {
                                        const want = checked;
                                        checked = Qt.binding(function() { return backend.autostart; });
                                        backend.changeAutostart(want);
                                    }
                                }
                                Controls.Label {
                                    Layout.maximumWidth: Kirigami.Units.gridUnit * 22
                                    text: backend.i18n("Runs kpdrive in the background with a tray icon so your files stay in sync.")
                                    wrapMode: Text.WordWrap
                                    opacity: 0.7
                                    font: Kirigami.Theme.smallFont
                                }
                            }

                            Kirigami.Separator {
                                Kirigami.FormData.isSection: true
                                Kirigami.FormData.label: backend.i18n("Logs")
                            }

                            RowLayout {
                                Kirigami.FormData.label: backend.i18n("Keep logs for:")

                                Controls.SpinBox {
                                    from: 1
                                    to: 3650
                                    value: backend.retentionDays
                                    onValueModified: backend.setRetention(value)
                                }
                                // TRANSLATORS: after the number in "Keep logs for: [30] days"
                                Controls.Label { text: backend.i18n("days") }
                            }

                            Controls.ComboBox {
                                // TRANSLATORS: label before a dropdown choosing which log levels are written to disk
                                Kirigami.FormData.label: backend.i18n("Store:")
                                textRole: "text"
                                valueRole: "value"
                                model: [
                                    // TRANSLATORS: dropdown choice, store warnings and errors only
                                    { text: backend.i18n("Warnings and errors"), value: "WARN" },
                                    // TRANSLATORS: dropdown choice, store every log line
                                    { text: backend.i18n("Everything"), value: "INFO" },
                                    // TRANSLATORS: dropdown choice, store errors only
                                    { text: backend.i18n("Errors only"), value: "ERROR" },
                                ]
                                currentIndex: Math.max(0, indexOfValue(backend.logLevel))
                                onActivated: backend.changeLogLevel(currentValue)
                            }
                        }
                    }

                    // ---- Logs -----------------------------------------------
                    Item {
                        ColumnLayout {
                            anchors.fill: parent
                            anchors.margins: Kirigami.Units.largeSpacing
                            spacing: Kirigami.Units.smallSpacing

                            RowLayout {
                                Layout.fillWidth: true

                                Kirigami.SearchField {
                                    id: search
                                    Layout.fillWidth: true
                                    placeholderText: backend.i18n("Search the log")
                                    onTextChanged: backend.searchLogs(text)
                                }

                                Controls.Label {
                                    textFormat: Text.PlainText
                                    text: root.sub(backend.i18np("{n} line", "{n} lines", backend.logLines.length), "{n}", backend.logLines.length)
                                    opacity: 0.7
                                }
                            }

                            Item {
                                Layout.fillWidth: true
                                Layout.fillHeight: true

                                Controls.ScrollView {
                                    id: logScroll
                                    anchors.fill: parent
                                    clip: true
                                    visible: backend.logLines.length > 0

                                    // Newest first, so what just happened is
                                    // in view without scrolling.
                                    function toTop() {
                                        logScroll.contentItem.contentY = 0;
                                    }

                                    // The whole log is one laid-out document
                                    // rather than a virtualised list, which is
                                    // what allows a selection to cross lines.
                                    // Laying it out costs memory per line, so
                                    // the backend hands over only its newest
                                    // hundred.
                                    TextEdit {
                                        id: logView
                                        width: logScroll.availableWidth
                                        readOnly: true
                                        selectByMouse: true
                                        selectByKeyboard: true
                                        textFormat: TextEdit.RichText
                                        wrapMode: TextEdit.WrapAnywhere
                                        font.family: "monospace"
                                        color: Kirigami.Theme.textColor
                                        selectionColor: Kirigami.Theme.highlightColor
                                        selectedTextColor: Kirigami.Theme.highlightedTextColor
                                        text: root.renderLog(backend.logLines)

                                        // A new search replaces the text; the
                                        // view has to go back to the newest
                                        // line with it.
                                        onTextChanged: Qt.callLater(logScroll.toTop)

                                        Controls.Menu {
                                            id: logMenu
                                            Controls.MenuItem {
                                                // TRANSLATORS: right-click menu item, copies the selected log text
                                                text: backend.i18n("Copy")
                                                enabled: logView.selectedText.length > 0
                                                onTriggered: logView.copy()
                                            }
                                            Controls.MenuItem {
                                                // TRANSLATORS: right-click menu item, selects the whole log view
                                                text: backend.i18n("Select all")
                                                onTriggered: logView.selectAll()
                                            }
                                        }

                                        TapHandler {
                                            acceptedButtons: Qt.RightButton
                                            onTapped: logMenu.popup()
                                        }
                                    }
                                }

                                Kirigami.PlaceholderMessage {
                                    anchors.centerIn: parent
                                    width: parent.width - Kirigami.Units.gridUnit * 4
                                    visible: backend.logLines.length === 0
                                    icon.name: search.text.length > 0 ? "edit-none" : "view-history"
                                    text: search.text.length > 0 ? backend.i18n("No lines match") : backend.i18n("Nothing logged yet")
                                    explanation: search.text.length > 0
                                                 ? root.plain(root.sub(backend.i18n("No line since the sync daemon started contains “{term}”."), "{term}", search.text))
                                                 : backend.i18n("This shows what has happened since the sync daemon started.")
                                }
                            }
                        }
                    }

                    // ---- About ----------------------------------------------
                    Controls.ScrollView {
                        id: aboutScroll
                        contentWidth: availableWidth

                        ColumnLayout {
                            width: aboutScroll.availableWidth
                            spacing: Kirigami.Units.largeSpacing

                            Item { implicitHeight: Kirigami.Units.gridUnit }

                            Kirigami.Icon {
                                Layout.alignment: Qt.AlignHCenter
                                source: "folder-cloud"
                                implicitWidth: Kirigami.Units.iconSizes.enormous
                                implicitHeight: Kirigami.Units.iconSizes.enormous
                            }

                            Kirigami.Heading {
                                Layout.alignment: Qt.AlignHCenter
                                level: 1
                                text: "kpdrive"
                            }

                            Controls.Label {
                                Layout.alignment: Qt.AlignHCenter
                                text: backend.i18n("Proton Drive sync client for KDE Plasma")
                                opacity: 0.7
                            }

                            Kirigami.FormLayout {
                                Layout.fillWidth: true

                                Controls.Label {
                                    Kirigami.FormData.label: backend.i18n("Version:")
                                    text: backend.version
                                }

                                RowLayout {
                                    Kirigami.FormData.label: backend.i18n("Update:")
                                    visible: backend.updateVersion.length > 0

                                    Rectangle {
                                        width: Kirigami.Units.smallSpacing * 2
                                        height: width
                                        radius: width / 2
                                        color: Kirigami.Theme.highlightColor
                                        Layout.alignment: Qt.AlignVCenter
                                    }
                                    Controls.Label {
                                        textFormat: Text.PlainText
                                        text: root.sub(backend.i18n("kpdrive {version} is available"), "{version}", backend.updateVersion)
                                    }
                                    Controls.Button {
                                        visible: backend.updateInstallable
                                        enabled: !backend.updating
                                        text: backend.updating ? backend.i18n("Updating…") : backend.i18n("Update")
                                        icon.name: "system-software-update"
                                        onClicked: backend.installUpdate()
                                    }
                                    // No package for this system: install it by hand.
                                    Controls.Button {
                                        visible: !backend.updateInstallable
                                        text: backend.i18n("Download page")
                                        icon.name: "internet-services"
                                        onClicked: {
                                            if (backend.updatePage.startsWith("https://github.com/creadri/kpdrive/"))
                                                root.open(backend.updatePage, backend.i18n("the release page"));
                                            else
                                                backend.status = root.sub(root.sub(backend.i18n("Could not open {what} ({url})"), "{what}", backend.i18n("the release page")), "{url}", backend.updatePage);
                                        }
                                    }
                                }

                                Controls.CheckBox {
                                    text: backend.i18n("Check for updates once a day")
                                    checked: backend.checkUpdates
                                    onToggled: {
                                        const want = checked;
                                        checked = Qt.binding(function() { return backend.checkUpdates; });
                                        backend.changeCheckUpdates(want);
                                    }
                                }

                                RowLayout {
                                    Kirigami.FormData.label: backend.i18n("Licence:")

                                    Controls.Label { text: backend.license }
                                    Controls.Button {
                                        text: backend.i18n("Read the licence")
                                        icon.name: "license"
                                        onClicked: root.open("https://www.gnu.org/licenses/gpl-3.0.html", backend.i18n("the licence"))
                                    }
                                }

                                RowLayout {
                                    Kirigami.FormData.label: backend.i18n("Project:")

                                    Controls.Button {
                                        text: backend.i18n("Source code")
                                        icon.name: "internet-services"
                                        onClicked: root.open("https://github.com/creadri/kpdrive", backend.i18n("the project page"))
                                    }
                                    Controls.Button {
                                        text: backend.i18n("Report a bug")
                                        icon.name: "tools-report-bug"
                                        onClicked: root.open("https://github.com/creadri/kpdrive/issues", backend.i18n("the issue tracker"))
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

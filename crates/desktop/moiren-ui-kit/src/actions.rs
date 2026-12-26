//! Application-wide gpui actions: `Quit` exits the app from any window
//! (registered on the app context), `Undo` and `Redo` name the graph
//! journal shortcuts the shell binds to ctrl-z / ctrl-y / ctrl-shift-z,
//! the `SwitchTo*` / `ToggleSettings` pair gives the toolbar's workspace
//! tabs and gear their keyboard equivalents, and `SaveProject` /
//! `SaveProjectAs` / `OpenProject` name the session menu's file actions.
gpui_kit::actions!(
    moiren_actions,
    [
        Quit,
        Undo,
        Redo,
        SwitchToGraph,
        SwitchToMixer,
        SwitchToMatrix,
        SwitchToDevices,
        ToggleSettings,
        SaveProject,
        SaveProjectAs,
        OpenProject,
    ]
);

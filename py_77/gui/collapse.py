class CollapsePolicy:
    def __init__(self, app):
        self.app = app

    def build(self):
        pass

    def _card_collapsed(self, panel, card_id):
        override = (self.app.msg_collapse_override if panel == "messages" else self.app.block_collapse_override).get(card_id)
        if override is not None:
            return override
        var = self.app.collapse_messages_var if panel == "messages" else self.app.collapse_blocks_var
        return bool(var.get())

    def _toggle_card_collapse(self, panel, card_id):
        overrides = self.app.msg_collapse_override if panel == "messages" else self.app.block_collapse_override
        collapsed = not self._card_collapsed(panel, card_id)
        overrides[card_id] = collapsed
        views = self.app.message_views if panel == "messages" else self.app.block_views
        view = views.get(card_id)
        if not view:
            return
        area = view.get("area")
        if not area or not area.winfo_exists():
            return
        if collapsed:
            area.pack_forget()
        else:
            area.pack(fill="both", expand=True)

    def _on_collapse_all_toggled(self, panel):
        if panel == "messages":
            views = self.app.message_views
            override = self.app.msg_collapse_override
        else:
            views = self.app.block_views
            override = self.app.block_collapse_override

        if self.app.destroy_on_collapse.get():
            override.clear()
            if panel == "messages":
                self.app._render_messages()
            else:
                self.app._render_blocks()
            return

        target = bool(
            self.app.collapse_messages_var.get() if panel == "messages" else self.app.collapse_blocks_var.get()
        )
        override.clear()
        for card_id, view in views.items():
            area = view.get("area")
            if not area or not area.winfo_exists():
                continue
            if target:
                area.pack_forget()
            else:
                area.pack(fill="both", expand=True)

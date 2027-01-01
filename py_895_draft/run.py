import sys
sys.dont_write_bytecode = True

from gui.app import SingleTextApp
import tkinter as tk


def main() -> None:
    root = tk.Tk()
    app = SingleTextApp(root)
    root.mainloop()


if __name__ == "__main__":
    main()

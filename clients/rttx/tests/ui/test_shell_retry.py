"""Black-box client+daemon AT-SPI test for retrying a pane's failed shell."""

import os
import shutil
import tempfile
import time
import unittest

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi

from common import AppFixture, click, find_all_by_role, is_showing, terminal_text

# Stands in for the user's shell. It asks the terminal for its background
# colour and prints the marker only once the answer has arrived as input, which
# takes the pane's whole input path: terminal widget, client, daemon, PTY.
SHELL_SCRIPT = r"""#!/bin/sh
stty raw -echo
sleep 1
printf '\033]11;?\007'
dd bs=1 count=8 >/dev/null 2>&1
stty sane
echo INPUT_ARRIVED
exec cat
"""
MARKER = "INPUT_ARRIVED"
# Only accessibility actions drive this test. Synthetic keyboard and pointer
# events go to the desktop session that owns the accessibility registry, not to
# the private compositor, so key handling is covered by the widget tests.


class TestShellStartupRetry(unittest.TestCase):

    def setUp(self) -> None:
        self.shell_dir = tempfile.mkdtemp(prefix="rttx-ui-shell-")
        self.working_shell = os.path.join(self.shell_dir, "working-shell")
        with open(self.working_shell, "w", encoding="utf-8") as script:
            script.write(SHELL_SCRIPT)
        os.chmod(self.working_shell, 0o755)
        # A second way to fail: a shell that exists but cannot be executed.
        self.not_executable = os.path.join(self.shell_dir, "not-executable")
        with open(self.not_executable, "w", encoding="utf-8"):
            pass
        # The daemon's $SHELL: removing the link makes shell startup fail.
        self.shell = os.path.join(self.shell_dir, "shell")
        os.symlink(self.working_shell, self.shell)

        self.fixture = AppFixture(disable_shell_spawn=False, extra_env={"SHELL": self.shell})
        self.fixture.start_daemon()
        self.fixture.start()

    def tearDown(self) -> None:
        self.fixture.stop()
        shutil.rmtree(self.shell_dir, ignore_errors=True)

    def _showing(self, role: Atspi.Role) -> list:
        return [n for n in find_all_by_role(self.fixture.atspi_app, role) if is_showing(n)]

    def _showing_labels(self) -> list[str]:
        return [node.get_name() or "" for node in self._showing(Atspi.Role.LABEL)]

    def _retry_buttons(self) -> list:
        buttons = self._showing(Atspi.Role.PUSH_BUTTON)
        return [node for node in buttons if node.get_name() == "Retry Shell"]

    def _wait_until(self, condition, message: str) -> None:
        deadline = time.monotonic() + 40.0
        while not condition():
            self.assertLess(
                time.monotonic(), deadline, f"{message}; labels: {self._showing_labels()}"
            )
            time.sleep(0.2)

    def _wait_for_markers(self, terminal: Atspi.Accessible, count: int) -> None:
        """Wait until *terminal* shows the marker *count* times."""
        self._wait_until(
            lambda: terminal_text(terminal).count(MARKER) >= count,
            f"terminal shows: {terminal_text(terminal)!r}",
        )
        self.assertEqual(terminal_text(terminal).count(MARKER), count)

    def _terminal_of(self, node: Atspi.Accessible) -> Atspi.Accessible:
        """The terminal of the pane that contains *node*."""
        while node is not None:
            terminals = find_all_by_role(node, Atspi.Role.TERMINAL)
            if terminals:
                self.assertEqual(len(terminals), 1, "walked past the pane")
                return terminals[0]
            node = node.get_parent()
        self.fail("no terminal found beside the node")

    def _assert_both_panes_show_the_failure(self) -> None:
        self._wait_until(
            lambda: len(self._retry_buttons()) == 2
            and all(self._is_sensitive(button) for button in self._retry_buttons()),
            "both panes must offer to retry their shell",
        )
        labels = self._showing_labels()
        self.assertEqual(labels.count("Shell failed"), 2, labels)
        causes = [label for label in labels if "Shell failed to start" in label]
        self.assertEqual(len(causes), 2, labels)
        self.assertTrue(all("No such file" in cause for cause in causes), causes)
        for button in self._retry_buttons():
            self.assertTrue(button.get_state_set().contains(Atspi.StateType.FOCUSABLE))
        self.assertEqual(
            len(self.fixture.wait_for_terminal_count(2, timeout=20.0)), 2, "the layout is kept"
        )

    def _assert_both_panes_keep_their_scrollback(self) -> None:
        for terminal in self.fixture.showing_terminals():
            self._wait_for_markers(terminal, 1)

    @staticmethod
    def _is_sensitive(node: Atspi.Accessible) -> bool:
        return node.get_state_set().contains(Atspi.StateType.SENSITIVE)

    def _create_two_pane_workspace(self) -> None:
        self.fixture.activate_action("create-managed-local")
        connected = self.fixture.wait_for_showing_name(
            Atspi.Role.LABEL, "Connected", timeout=20.0
        )
        self.assertIsNotNone(connected, "managed workspace never reached Connected state")
        split = self.fixture.wait_for_showing_name(
            Atspi.Role.PUSH_BUTTON, "Split horizontally", timeout=10.0
        )
        self.assertTrue(click(split))
        terminals = self.fixture.wait_for_terminal_count(2, timeout=20.0)
        self.assertEqual(len(terminals), 2)
        for terminal in terminals:
            self._wait_for_markers(terminal, 1)
        self.fixture.activate_action("save-state")

    def test_failed_shell_is_shown_and_recovers_on_retry(self) -> None:
        self._create_two_pane_workspace()

        # The running app reattaches to a daemon that cannot start the shells.
        os.remove(self.shell)
        self.fixture.restart_daemon()
        self._assert_both_panes_show_the_failure()
        self._assert_both_panes_keep_their_scrollback()

        # A lost connection takes the retry away until the app has reattached.
        buttons = self._retry_buttons()
        self.fixture.stop_daemon()
        self._wait_until(
            lambda: not any(self._is_sensitive(button) for button in buttons),
            "retry must be unavailable without a daemon",
        )
        self.fixture.start_daemon()
        self._assert_both_panes_show_the_failure()
        self._assert_both_panes_keep_their_scrollback()

        # A freshly started app attaching shows the same. VTE publishes no
        # accessible text for a new terminal until fresh output arrives, so its
        # scrollback is checked below, once each retry has produced some.
        self.fixture.restart_app()
        self._assert_both_panes_show_the_failure()

        # A retry that fails again shows the new cause and offers another.
        os.symlink(self.not_executable, self.shell)
        retried, other = self._retry_buttons()
        retried_terminal = self._terminal_of(retried)
        other_terminal = self._terminal_of(other)
        self.assertTrue(click(retried), "Retry Shell must expose an accessible action")
        self._wait_until(
            lambda: any(
                "Retry failed" in label and "Permission denied" in label
                for label in self._showing_labels()
            ),
            "the failed retry must show its cause",
        )
        self._wait_until(
            lambda: len(self._retry_buttons()) == 2 and self._is_sensitive(retried),
            "another retry must be offered",
        )

        # Once the cause is cleared the same pane recovers; the other is as it was.
        os.remove(self.shell)
        os.symlink(self.working_shell, self.shell)
        self.assertTrue(click(retried))
        # The old marker is the kept scrollback; the new one needs input to
        # have reached the new shell.
        self._wait_for_markers(retried_terminal, 2)
        self._wait_until(
            lambda: len(self._retry_buttons()) == 1, "the recovered pane must drop the offer"
        )
        labels = self._showing_labels()
        self.assertEqual(labels.count("Connected"), 1, labels)
        self.assertEqual(labels.count("Shell failed"), 1, labels)

        self.assertTrue(click(self._retry_buttons()[0]))
        self._wait_for_markers(other_terminal, 2)
        self._wait_until(lambda: not self._retry_buttons(), "no failure may remain")
        self.assertEqual(self._showing_labels().count("Connected"), 2)
        self._wait_for_markers(retried_terminal, 2)  # its shell was left running


if __name__ == "__main__":
    unittest.main()

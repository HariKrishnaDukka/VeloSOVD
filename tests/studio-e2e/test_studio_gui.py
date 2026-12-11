"""VeloSOVD Studio desktop GUI test.

Selenium drives the real Tauri window through tauri-driver (WebDriver). Think of it as a
test harness that "presses the buttons" of the finished program: it finds screen elements
by their visible text, clicks, types, and checks what is shown. Run it with
tools/studio_e2e.sh - that script starts the driver and sets the variables below.

It needs the full stack running (network, ECUs, central, auth-service, tunnels).
It sends ONE wrong password per run (the account locks after 5 failures in a row).
Nothing here writes to the vehicle: it only logs in, reads, and logs out.
"""
import functools
import os
import pathlib
import re
import sys
import unittest

from selenium import webdriver
from selenium.common.exceptions import TimeoutException
from selenium.webdriver.common.by import By
from selenium.webdriver.common.options import ArgOptions
from selenium.webdriver.support.ui import WebDriverWait


def need(name):
    value = os.environ.get(name)
    if not value:
        sys.exit(f"missing environment variable {name} (run tools/studio_e2e.sh)")
    return value


APP = need("STUDIO_E2E_APP")
PASSWORD = need("STUDIO_E2E_PASSWORD")
USER = os.environ.get("STUDIO_E2E_USER", "hari")
ROLE = os.environ.get("STUDIO_E2E_ROLE", "technician")
DRIVER_URL = os.environ.get("STUDIO_E2E_DRIVER", "http://127.0.0.1:4444")
OUT = pathlib.Path(os.environ.get("STUDIO_E2E_OUT", "/tmp/studio-e2e"))
WRONG_PASSWORD = "wrong-password-for-e2e"

LOGIN_USER = "//label[contains(., 'USER NAME')]//input"
LOGIN_PASS = "//label[contains(., 'PASSWORD')]//input"
SIGN_IN = "//button[@type='submit']"
FOOTER = "//footer"


def tab(title):
    # dockview draws every window tab as a div with class "dv-tab"
    return f"//div[contains(@class, 'dv-tab')]//*[normalize-space(text())='{title}']"


def step(name):
    """Take a screenshot when a step fails (like dumping state on an assert)."""
    def wrap(fn):
        @functools.wraps(fn)
        def run(self):
            try:
                fn(self)
            except BaseException:
                self.shot("FAILED-" + name)
                raise
        return run
    return wrap


class StudioGui(unittest.TestCase):
    driver = None

    @classmethod
    def setUpClass(cls):
        OUT.mkdir(parents=True, exist_ok=True)
        options = ArgOptions()
        options.set_capability("browserName", "wry")
        options.set_capability("tauri:options", {"application": APP})
        cls.driver = webdriver.Remote(command_executor=DRIVER_URL, options=options)

    @classmethod
    def tearDownClass(cls):
        if cls.driver:
            cls.driver.quit()

    # ---- helpers -------------------------------------------------------------------
    def shot(self, name):
        self.driver.save_screenshot(str(OUT / f"{name}.png"))

    def wait(self, check, what, seconds=20):
        try:
            return WebDriverWait(self.driver, seconds).until(check)
        except TimeoutException:
            self.fail(f"timeout after {seconds}s waiting for: {what}")

    def find(self, xpath):
        return self.driver.find_element(By.XPATH, xpath)

    def exists(self, xpath):
        return bool(self.driver.find_elements(By.XPATH, xpath))

    def visible(self, xpath):
        found = [e for e in self.driver.find_elements(By.XPATH, xpath) if e.is_displayed()]
        return found[0] if found else False

    def page_text(self):
        return self.driver.find_element(By.TAG_NAME, "body").text

    def open_tab(self, title):
        self.wait(lambda d: self.visible(tab(title)), f"tab '{title}'").click()

    def login_screen_shown(self):
        return self.visible(LOGIN_USER) and not self.exists(FOOTER)

    # ---- tests (run in this order) ---------------------------------------------------
    @step("01-login-screen")
    def test_01_login_screen(self):
        self.wait(lambda d: self.login_screen_shown(), "login screen")
        text = self.page_text()
        self.assertIn("VELOSOVD STUDIO", text)
        self.assertNotIn("Studio is not configured", text)
        self.assertFalse(self.find(SIGN_IN).is_enabled(), "Sign in must be disabled while empty")
        self.shot("01-login-screen")

    @step("02-wrong-password")
    def test_02_wrong_password_is_refused(self):
        self.find(LOGIN_USER).send_keys(USER)
        self.find(LOGIN_PASS).send_keys(WRONG_PASSWORD)
        self.find(SIGN_IN).click()
        self.wait(
            lambda d: self.visible("//div[contains(@class,'text-rose-300') and normalize-space()!='']"),
            "login error message",
        )
        self.assertTrue(self.login_screen_shown(), "must stay on the login screen")
        self.assertNotIn(WRONG_PASSWORD, self.page_text())
        self.shot("02-wrong-password")

    @step("03-login-ok")
    def test_03_login_ok(self):
        user_field, pass_field = self.find(LOGIN_USER), self.find(LOGIN_PASS)
        user_field.clear()
        pass_field.clear()
        user_field.send_keys(USER)
        pass_field.send_keys(PASSWORD)
        self.find(SIGN_IN).click()
        footer = self.wait(lambda d: self.visible(FOOTER), "status bar after login")
        self.wait(lambda d: "login expires in" in footer.text, "session in status bar")
        text = footer.text
        self.assertIn(USER, text)
        self.assertIn(ROLE, text)
        self.assertRegex(text, r"idle logout \d+ min")
        self.assertNotIn("browser dev mode", text)
        self.wait(lambda d: "central ok" in footer.text, "central ok in status bar", seconds=30)
        self.assertNotIn(PASSWORD, self.page_text())
        self.shot("03-logged-in")

    @step("04-session-panel")
    def test_04_session_panel(self):
        self.open_tab("Session & License")
        self.wait(lambda d: self.visible("//*[normalize-space(text())='SESSION']"), "session panel")
        text = self.page_text()
        self.assertIn(USER, text)
        self.assertIn(ROLE, text)
        self.shot("04-session-panel")

    @step("05-explorer-faults")
    def test_05_explorer_faults(self):
        self.open_tab("SOVD Explorer")
        self.wait(lambda d: self.visible("//h2[normalize-space()='SOVD Explorer']"), "explorer heading")
        heading = self.wait(
            lambda d: self.visible("//h3[contains(., ' shown')]"), "fault heading").text
        match = re.fullmatch(r"ECM · (\d+) shown", heading.strip())
        self.assertIsNotNone(match, f"unexpected fault heading: {heading!r}")
        count = int(match.group(1))
        print(f"\n  ECM faults shown: {count}", file=sys.stderr)
        if count == 0:
            self.assertIn("No faults match this filter.", self.page_text())
        # one request made by the user: the default "GET /api/ecus"
        self.find("//button[contains(., 'Send request')]").click()
        self.wait(lambda d: self.visible("//button[contains(., 'Send request')]"), "request finished")
        self.shot("05-explorer-ecm-faults")

    @step("06-trace")
    def test_06_trace_has_no_secrets(self):
        self.open_tab("Trace")
        rows = "//table//tbody/tr"
        self.wait(lambda d: len(d.find_elements(By.XPATH, rows)) >= 1, "trace rows")
        texts = [r.text for r in self.driver.find_elements(By.XPATH, rows)]
        print(f"\n  trace rows: {len(texts)}", file=sys.stderr)
        mine = [t for t in texts if USER in t and "/api/" in t and " 200" in t.replace("\n", " ")]
        self.assertTrue(mine, f"no 200 request by {USER} in the trace; first rows: {texts[:3]}")
        self.driver.find_elements(By.XPATH, rows)[0].click()
        page = self.page_text()
        self.assertNotIn(PASSWORD, page)
        self.assertNotIn(WRONG_PASSWORD, page)
        self.assertNotIn("Bearer ", page)
        self.shot("06-trace")

    @step("07-logout")
    def test_07_logout(self):
        self.find("//footer//button[contains(., 'logout')]").click()
        self.wait(lambda d: self.login_screen_shown(), "login screen after logout")
        self.assertIn("You have been signed out.", self.page_text())
        self.assertFalse(self.exists(tab("SOVD Explorer")), "workspace must be gone after logout")
        self.shot("07-after-logout")


if __name__ == "__main__":
    unittest.main(verbosity=2)

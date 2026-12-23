from playwright.sync_api import sync_playwright, expect
import subprocess, time, sys

server = subprocess.Popen([sys.executable, "serve.py", "fixture", "18768"])
try:
    with sync_playwright() as pw:
        browser = pw.chromium.launch(channel="chrome", headless=True)
        page = browser.new_page()
        page.set_default_timeout(6000)
        page.goto("http://127.0.0.1:18768")
        page.locator("#search").fill("Studio")
        page.locator("#rows button").first.click()
        expect(page.locator("video")).to_have_js_property("error", None)
        expect(page.locator("video")).to_have_js_property("paused", False)
        page.locator("article .comment").first.fill("fixture review")
        page.get_by_text("Approve", exact=True).first.click()
        page.wait_for_selector('#notice:text("Saved locally")')
        page.reload()
        assert page.locator("article .comment").first.input_value() == "fixture review"
        assert (
            page.request.get("http://127.0.0.1:18768/approved-edits.json").json()[0][
                "comment"
            ]
            == "fixture review"
        )
        page.get_by_text("Reject", exact=True).first.click()
        page.wait_for_selector('#notice:text("Saved locally")')
        page.get_by_text("Reset", exact=True).first.click()
        expect(page.locator("article h2").first).to_contain_text("pending")
        browser.close()
        print("Browser review passed")
finally:
    server.terminate()
    server.wait()

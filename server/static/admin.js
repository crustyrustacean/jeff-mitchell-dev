// server/static/admin.js — control-panel chrome behavior.
// Mirrors scripts/theme.ts from the site. The inline bootstrap in
// base_admin.html handles first paint; initTheme() covers pages that
// reach the DOM without it (e.g. scripts disabled then re-enabled).

const THEME_STORAGE_KEY = "theme";

function readStoredTheme() {
    try {
        const stored = localStorage.getItem(THEME_STORAGE_KEY);
        return stored === "dark" || stored === "light" ? stored : null;
    } catch {
        return null;
    }
}

function saveTheme(theme) {
    try {
        localStorage.setItem(THEME_STORAGE_KEY, theme);
    } catch {
        // Private browsing and blocked storage should not break the toggle.
    }
}

function initTheme() {
    if (document.documentElement.getAttribute("data-theme")) {
        return;
    }
    const systemPrefersDark = window.matchMedia?.("(prefers-color-scheme: dark)").matches;
    document.documentElement.setAttribute(
        "data-theme",
        readStoredTheme() ?? (systemPrefersDark ? "dark" : "light"),
    );
}

function updateToggleIcon() {
    const button = document.querySelector(".theme-toggle");
    if (!button) {
        return;
    }
    const isDark = document.documentElement.getAttribute("data-theme") === "dark";
    button.textContent = isDark ? "☀" : "☾";
    button.setAttribute("aria-label", isDark ? "Switch to light mode" : "Switch to dark mode");
}

function bindThemeToggle() {
    const button = document.querySelector(".theme-toggle");
    if (!button) {
        return;
    }
    button.addEventListener("click", () => {
        const current = document.documentElement.getAttribute("data-theme") === "dark" ? "dark" : "light";
        const next = current === "dark" ? "light" : "dark";
        document.documentElement.setAttribute("data-theme", next);
        saveTheme(next);
        updateToggleIcon();
    });
    updateToggleIcon();
}

initTheme();
bindThemeToggle();

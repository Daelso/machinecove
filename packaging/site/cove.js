// The games at the top of the page can be ticked and sunk into Steam, as in the program.

const add = document.querySelector("#add");
const label = add.querySelector("span");
const count = document.querySelector("#count");
const region = document.querySelector("#try");
const hulls = [...document.querySelectorAll(".hull")];
const games = n => (n === 1 ? "1 game" : `${n} games`);
// A small screen shows fewer.
const shown = () => hulls.filter(h => h.offsetParent);
const ticked = () => shown().filter(h => h.getAttribute("aria-pressed") === "true");
let done = false;

function show() {
    const [all, chosen] = [shown().length, ticked().length];
    count.textContent = done ? `${games(chosen)} in Steam` : `${all} new games`;
    label.textContent = done ? "Take it back" : chosen ? `Add ${games(chosen)} to Steam` : "No games ticked";
    add.disabled = !done && chosen === 0;
}

function toggle() {
    if (add.disabled) return;
    done = !done;
    for (const h of hulls) {
        h.classList.toggle("sunk", done && h.getAttribute("aria-pressed") === "true");
        h.setAttribute("aria-disabled", done);
    }
    show();
    if (!done) return;
    // Far enough down to see where they went.
    const shelf = document.querySelector(".shelf").getBoundingClientRect().bottom + 24;
    const room = add.getBoundingClientRect().top - 16;
    const by = Math.min(shelf - innerHeight, room);
    if (by > 0) scrollBy({ top: by });
}

hulls.forEach((h, i) => {
    h.style.setProperty("--i", i);
    h.addEventListener("click", () => {
        if (done) return;
        h.setAttribute("aria-pressed", h.getAttribute("aria-pressed") !== "true");
        show();
    });
});
add.addEventListener("click", toggle);
region.addEventListener("keydown", e => {
    if (e.ctrlKey || e.altKey || e.metaKey) return;
    if (e.key.toLowerCase() === "x" && !e.repeat) return toggle();
    const step = { ArrowLeft: -1, ArrowRight: 1 }[e.key];
    const at = shown().indexOf(document.activeElement);
    if (!step || at < 0) return;
    e.preventDefault();
    shown()[at + step]?.focus();
});
matchMedia("(max-width: 760px)").addEventListener("change", show);
add.hidden = false;
show();

for (const code of navigator.clipboard ? document.querySelectorAll(".command code") : []) {
    const button = document.createElement("button");
    button.type = "button";
    button.textContent = "Copy";
    button.addEventListener("click", async () => {
        try {
            await navigator.clipboard.writeText(code.textContent);
            button.textContent = "Copied";
        } catch {
            getSelection().selectAllChildren(code);
            button.textContent = "Selected";
        }
        setTimeout(() => (button.textContent = "Copy"), 2000);
    });
    code.after(button);
}

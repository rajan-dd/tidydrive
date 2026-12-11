const form = document.getElementById("form");
const message = document.getElementById("message");
const go = document.getElementById("go");
const word = document.getElementById("word");
// A one-time link (/login?invite=...) greets the person and lets them choose a password.
const invite = new URLSearchParams(location.search).get("invite");
const again = document.getElementById("again");
const hello = document.getElementById("hello");
const READY = invite ? "Save and open" : "Log in";
let dead = false;
if (invite) {
  document.getElementById("name").hidden = true;
  document.getElementById("name-label").hidden = true;
  document.getElementById("again-label").hidden = false;
  again.hidden = false;
  again.required = true;
  document.querySelector('label[for="password"]').textContent = "Choose a password (10 letters or more)";
  document.getElementById("password").autocomplete = "new-password";
  word.textContent = READY;
  go.disabled = true;
  hello.hidden = false;
  hello.textContent = "Opening your link…";
  fetch("/api/invite/name", {
    method: "POST",
    headers: { "Content-Type": "application/json", "X-TidyDrive": "1" },
    body: JSON.stringify({ token: invite }),
  })
    .then(async (answer) => {
      const body = await answer.json();
      if (!answer.ok) throw new Error(body.error);
      hello.replaceChildren();
      const strong = document.createElement("strong");
      strong.textContent = `Welcome, ${body.name}`;
      hello.append(strong, "Choose the password you will log in with. This link works once.");
      go.disabled = false;
    })
    .catch((problem) => {
      // A used or old link: nothing to type here, only the way to the plain log-in.
      hello.replaceChildren();
      const strong = document.createElement("strong");
      strong.textContent = "This link cannot be used";
      hello.append(strong, problem.message || "The server did not answer.");
      for (const id of ["password", "again", "again-label", "show"]) document.getElementById(id).hidden = true;
      document.querySelector('label[for="password"]').hidden = true;
      document.querySelector(".row").hidden = true;
      go.disabled = false;
      word.textContent = "Go to log in";
      go.focus();
      document.getElementById("password").required = false;
      again.required = false;
      dead = true;
    });
}

form.addEventListener("submit", async (event) => {
  event.preventDefault();
  if (dead) {
    location.replace("/login");
    return;
  }
  if (invite && password.value !== again.value) {
    message.textContent = "The two passwords are not the same.";
    void form.offsetWidth;
    form.classList.add("wrong");
    again.select();
    return;
  }
  go.disabled = true;
  go.setAttribute("aria-busy", "true");
  word.textContent = "Checking…";
  message.textContent = "";
  form.classList.remove("wrong");
  try {
    const answer = await fetch(invite ? "/api/invite/use" : "/api/login", {
      method: "POST",
      headers: { "Content-Type": "application/json", "X-TidyDrive": "1" },
      body: JSON.stringify(
        invite
          ? { token: invite, password: password.value }
          : { name: document.getElementById("name").value, password: password.value },
      ),
    });
    if (answer.ok) {
      word.textContent = "Opening…";
      form.classList.add("right");
      location.replace("/");
      return;
    }
    message.textContent = (await answer.json()).error;
  } catch {
    message.textContent = "The server did not answer.";
  }
  go.disabled = false;
  go.removeAttribute("aria-busy");
  word.textContent = READY;
  // A shake, and the password is ready to be typed again.
  void form.offsetWidth;
  form.classList.add("wrong");
  password.select();
});

// The eye shows what was typed; a wrong password is most often a typing slip or Caps Lock.
const password = document.getElementById("password");
const show = document.getElementById("show");
const caps = document.getElementById("caps");
show.addEventListener("click", () => {
  const on = password.type === "password";
  password.type = on ? "text" : "password";
  show.setAttribute("aria-pressed", String(on));
  show.title = on ? "Hide the password" : "Show the password";
  show.setAttribute("aria-label", show.title);
  password.focus();
});
for (const kind of ["keydown", "keyup"]) {
  password.addEventListener(kind, (event) => {
    if (event.getModifierState) caps.hidden = !event.getModifierState("CapsLock");
  });
}

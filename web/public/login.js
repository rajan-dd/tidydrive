const form = document.getElementById("form");
const message = document.getElementById("message");
const go = document.getElementById("go");
form.addEventListener("submit", async (event) => {
  event.preventDefault();
  go.disabled = true;
  message.textContent = "";
  try {
    const answer = await fetch("/api/login", {
      method: "POST",
      headers: { "Content-Type": "application/json", "X-TidyDrive": "1" },
      body: JSON.stringify({
        name: document.getElementById("name").value,
        password: document.getElementById("password").value,
      }),
    });
    if (answer.ok) {
      location.replace("/");
      return;
    }
    message.textContent = (await answer.json()).error;
  } catch {
    message.textContent = "The server did not answer.";
  }
  go.disabled = false;
});

import { mount } from "svelte";
import App from "./App.svelte";
import "./app.css";
import { startLive } from "./live";

startLive();

mount(App, { target: document.getElementById("app")! });

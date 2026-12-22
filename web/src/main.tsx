import { createRoot } from "react-dom/client";
import { DashboardApp } from "./components/DashboardApp";
import "./styles.css";

createRoot(document.getElementById("root") as HTMLElement).render(<DashboardApp />);

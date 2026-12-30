import { Component, type ErrorInfo, type ReactNode } from "react";
import styles from "./ErrorBoundary.module.css";

interface ErrorBoundaryProps {
  children: ReactNode;
}

interface ErrorBoundaryState {
  hasError: boolean;
  message: string;
}

export default class ErrorBoundary extends Component<ErrorBoundaryProps, ErrorBoundaryState> {
  state: ErrorBoundaryState = { hasError: false, message: "" };

  static getDerivedStateFromError(error: Error): ErrorBoundaryState {
    return { hasError: true, message: error.message || "Unknown error" };
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    console.error("[ErrorBoundary]", error, info.componentStack);
  }

  private handleReload = () => {
    window.location.reload();
  };

  render() {
    if (!this.state.hasError) {
      return this.props.children;
    }

    return (
      <div className={styles.fallback}>
        <div className={styles.panel}>
          <h1 className={styles.title}>
            Application Error
          </h1>
          <p className={styles.body}>
            Blackwell Ops encountered an unexpected error. Reload to recover.
          </p>
          {__BUILD_MODE__ === "dev" && this.state.message ? (
            <pre className={styles.detail}>
              {this.state.message}
            </pre>
          ) : null}
          <button
            type="button"
            onClick={this.handleReload}
            className={styles.reload}
          >
            RELOAD APP
          </button>
        </div>
      </div>
    );
  }
}
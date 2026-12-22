import {
  Alert,
  AlertDescription,
  Button,
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
  Input,
  Stack,
} from "@alexgorbatchev/shadcn";
import { LogInIcon } from "lucide-react";
import { useState, type FormEvent, type ReactElement } from "react";
import { DashboardApiError, exchangeAccessToken } from "../lib/api";
import { extractAccessToken } from "../lib/format";
import type { VoidCallback } from "../types";

export interface IAccessGateProps {
  isHub: boolean;
  initialError?: string;
  onAuthenticated: VoidCallback;
}

export function AccessGate({ isHub, initialError, onAuthenticated }: IAccessGateProps): ReactElement {
  const [tokenInput, setTokenInput] = useState("");
  const [errorMessage, setErrorMessage] = useState(initialError ?? "");
  const [isSubmitting, setIsSubmitting] = useState(false);

  async function handleSubmit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault();
    const token = extractAccessToken(tokenInput);
    if (!token) {
      setErrorMessage("That doesn't look like an access link.");
      return;
    }
    setIsSubmitting(true);
    setErrorMessage("");
    try {
      await exchangeAccessToken(token);
      onAuthenticated();
    } catch (error) {
      if (error instanceof DashboardApiError && error.status === 401) {
        setErrorMessage("That link didn't work. It may be from an earlier run of the dashboard.");
      } else if (error instanceof Error) {
        setErrorMessage(error.message);
      } else {
        setErrorMessage("Couldn't verify that access link.");
      }
    } finally {
      setIsSubmitting(false);
    }
  }

  return (
    <div data-testid="AccessGate" className="mx-auto mt-20 max-w-md px-4">
      <Card>
        <CardHeader>
          <CardTitle>This dashboard needs an access link</CardTitle>
          <CardDescription>
            {isHub
              ? "Setting it up yourself? Run `agent-auth dashboard hub` — it prints the link when it starts."
              : "Setting it up yourself? Run `agent-auth dashboard url` to print the link."}
          </CardDescription>
        </CardHeader>
        <CardContent>
          <form id="gate-form" onSubmit={handleSubmit}>
            <Stack gap="field">
              <div className="flex gap-2">
                <Input
                  id="gate-input"
                  type="password"
                  autoComplete="off"
                  placeholder="Paste access link"
                  aria-label="Access link"
                  required
                  value={tokenInput}
                  onValueChange={setTokenInput}
                  disabled={isSubmitting}
                />
                <Button type="submit" disabled={isSubmitting}>
                  <LogInIcon size={14} />
                  Open
                </Button>
              </div>
              {errorMessage ? (
                <Alert variant="destructive" id="gate-error">
                  <AlertDescription>{errorMessage}</AlertDescription>
                </Alert>
              ) : null}
            </Stack>
          </form>
        </CardContent>
      </Card>
    </div>
  );
}

import { faArrowsRotate, faEye, faSparkles, faTrash, faXmark } from "@awesome.me/kit-6050953220/icons/classic/solid";
import type { MenuEntry } from "@/panels/components/health/ActionMenuItems";

export interface CertificateActions {
  ask: () => void;
  viewYaml: () => void;
  /** Present when cmctl is installed: asks cert-manager to issue again now. */
  retry?: () => void;
  /** Present while an order is open: deleting it makes cert-manager start over. */
  cancelOrder?: () => void;
  /** Present when the certificate is saved to a Secret. */
  deleteSecret?: () => void;
}

export function certificateMenu(a: CertificateActions, { omitToolbar = false } = {}): MenuEntry[][] {
  return [
    [{ icon: faSparkles, label: "Ask Rigel", onClick: a.ask }],
    [
      ...(!omitToolbar && a.retry ? [{ icon: faArrowsRotate, label: "Retry now", onClick: a.retry }] : []),
      ...(omitToolbar ? [] : [{ icon: faEye, label: "View YAML…", onClick: a.viewYaml }]),
      ...(a.cancelOrder ? [{ icon: faXmark, label: "Cancel order…", onClick: a.cancelOrder }] : []),
    ],
    ...(a.deleteSecret ? [[{ icon: faTrash, label: "Delete saved certificate…", onClick: a.deleteSecret, destructive: true }]] : []),
  ].filter((g) => g.length > 0);
}

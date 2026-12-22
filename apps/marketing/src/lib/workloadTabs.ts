// The screenshots behind the Pods / Logs / Files / Nodes tabs.
import pods from "../assets/shots/pods.webp";
import logs from "../assets/shots/logs.webp";
import files from "../assets/shots/files.webp";
import nodes from "../assets/shots/nodes.webp";

export const WORKLOAD_TABS = [
  { id: "pods", name: "Pods", src: pods, text: "Status, CPU and memory for every pod. Open one to restart it, get a shell, or attach a debug container.", alt: "The Pods page with one pod's details open beside the list" },
  { id: "logs", name: "Logs", src: logs, text: "Tail logs from several pods in one stream, coloured by pod and searchable.", alt: "The Logs page streaming several pods at once" },
  { id: "files", name: "Files", src: files, text: "Browse a container's files, preview them, and copy them in or out.", alt: "The file browser open on a running container" },
  { id: "nodes", name: "Nodes", src: nodes, text: "CPU and memory use on every machine, with cordon and drain when you need to work on one.", alt: "The Nodes page showing processor and memory use on every machine" },
];

#!/usr/bin/env python3
"""Standardized benchmark entry point for Rivals 2 simulation accuracy.

Usage:
    python3 benchmark.py [path_to_replays_directory]

This script runs the `hits.score()` simulation against all found .lpr or
json replay files in the provided directory and outputs accuracy metrics.
"""

import sys
import os
sys.path.append(os.path.join(os.path.dirname(__file__), 'tools', 'sim'))
import glob
from rivalsim import hits

def run_benchmark(search_path='replays/'):
    # Ensure we look in the right place even if run from root
    if not os.path.exists(search_path):
        print(f"Path {search_path} not found. Please provide a directory containing replays.")
        return

    # Find all replay files
    replay_files = glob.glob(os.path.join(search_path, '*.lpr')) + \
                   glob.glob(os.path.join(search_path, '*.json'))
    
    if not replay_files:
        print(f"No replay files found in {search_path}.")
        return

    print(f"Running benchmark on {len(replay_files)} files...")
    hits.score(replay_files)

if __name__ == "__main__":
    path = sys.argv[1] if len(sys.argv) > 1 else 'replays/'
    run_benchmark(path)

import argparse
import csv


def inventory(path):
    with open(path, encoding="utf-8", newline="") as source:
        return [
            (row["sku"], int(row["quantity"]))
            for row in csv.DictReader(source)
        ]


def main():
    parser = argparse.ArgumentParser(description="Report warehouse inventory.")
    parser.add_argument("input", help="CSV containing sku and quantity columns")
    args = parser.parse_args()
    for sku, quantity in inventory(args.input):
        print(f"{sku}: {quantity}")


if __name__ == "__main__":
    main()

import { Text, type TextProps } from "react-native";

type PilsnerTrademarkTextProps = Omit<TextProps, "children" | "accessibilityLabel"> & {
  children: string;
};

export function PilsnerTrademarkText({ children, ...props }: PilsnerTrademarkTextProps) {
  const mark = "Pilsner";
  const start = children.indexOf(mark);
  if (start < 0) return <Text {...props}>{children}</Text>;
  const end = start + mark.length;

  return (
    <Text {...props} accessibilityLabel={children}>
      {children.slice(0, end)}
      <Text aria-hidden accessibilityElementsHidden importantForAccessibility="no-hide-descendants">
        {"\u2122"}
      </Text>
      {children.slice(end)}
    </Text>
  );
}

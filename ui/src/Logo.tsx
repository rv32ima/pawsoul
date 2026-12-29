export function PawSoulLogo({ size = 34 }: { size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 64 64"
      fill="none"
      xmlns="http://www.w3.org/2000/svg"
      aria-label="pawsoul logo"
    >
      <circle cx="32" cy="32" r="28" stroke="#f28fad" strokeWidth="3.2" />
      <circle
        cx="32"
        cy="32"
        r="22"
        stroke="#e6e9f2"
        strokeWidth="1.4"
        strokeDasharray="6.52 5"
      />
      <ellipse cx="19" cy="29.5" rx="3.2" ry="4.4" transform="rotate(-24 19 29.5)" fill="#f28fad" />
      <ellipse cx="26.8" cy="22" rx="3.3" ry="4.5" transform="rotate(-8 26.8 22)" fill="#f28fad" />
      <ellipse cx="37.2" cy="22" rx="3.3" ry="4.5" transform="rotate(8 37.2 22)" fill="#f28fad" />
      <ellipse cx="45" cy="29.5" rx="3.2" ry="4.4" transform="rotate(24 45 29.5)" fill="#f28fad" />
      <path
        d="M22.5 40.5C22.5 35 26.8 31.5 32 31.5C37.2 31.5 41.5 35 41.5 40.5C41.5 44.2 38.8 46.5 35.6 46.5C33.9 46.5 33 45.5 32 45.5C31 45.5 30.1 46.5 28.4 46.5C25.2 46.5 22.5 44.2 22.5 40.5Z"
        fill="#e6e9f2"
      />
    </svg>
  );
}

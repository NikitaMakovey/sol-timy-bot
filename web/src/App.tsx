import { useEffect, useRef } from "react";
import { Navigate, Route, Routes, useNavigate } from "react-router-dom";
import { useAuth } from "@/lib/auth";
import { Navbar } from "@/components/Navbar";
import { HomePage } from "@/pages/Home";
import { EventDetailPage } from "@/pages/EventDetail";
import { CreateEventPage } from "@/pages/CreateEvent";
import { HostDashboardPage } from "@/pages/HostDashboard";
import { MyTicketsPage } from "@/pages/MyTickets";
import { MyEventsPage } from "@/pages/MyEvents";
import { ProfilePage } from "@/pages/Profile";
import { PublicProfilePage } from "@/pages/PublicProfile";

export function App() {
  const { wallet, isNewUser } = useAuth();
  const navigate = useNavigate();
  const welcomed = useRef(false);

  // First-run: freshly signed-in users without a profile land on setup (spec §6.1.4).
  useEffect(() => {
    if (wallet && isNewUser && !welcomed.current) {
      welcomed.current = true;
      navigate("/profile?welcome=1");
    }
  }, [wallet, isNewUser, navigate]);

  return (
    <div className="min-h-dvh">
      <Navbar />
      <main className="max-w-xl mx-auto px-4">
        <Routes>
          <Route path="/" element={<HomePage />} />
          <Route path="/e/:id" element={<EventDetailPage />} />
          <Route path="/e/:id/manage" element={<HostDashboardPage />} />
          <Route path="/create" element={<CreateEventPage />} />
          <Route path="/tickets" element={<MyTicketsPage />} />
          <Route path="/hosting" element={<MyEventsPage />} />
          <Route path="/profile" element={<ProfilePage />} />
          <Route path="/u/:wallet" element={<PublicProfilePage />} />
          <Route path="*" element={<Navigate to="/" replace />} />
        </Routes>
      </main>
    </div>
  );
}
